// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory the machine keeps itself (a function's stack, built-in allocations, the program's data,
//! the thread's data): values by offset, so an address written to memory reads back as an
//! address.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::value::{QWORD, VECTOR, Value, mask};

/// A value of a range of memory: its place, its size in bytes and the value.
type PlacedValue = (i64, u32, Value);

const BITS_PER_BYTE: u32 = 8;

/// A value of a region and the bytes it lies over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Piece {
    start: i64,
    size: u32,
    value: Value,
}

impl Piece {
    fn end(&self) -> i64 {
        self.start + i64::from(self.size)
    }

    /// The bits of the piece from `from` to `to` (inside it), as their own piece.
    fn bits_between(&self, bits: u128, from: i64, to: i64) -> Result<Self, MachineError> {
        let skipped = u32::try_from(from - self.start).map_err(|_| MachineError::Offset(from))?;
        let size = u32::try_from(to - from).map_err(|_| MachineError::Offset(to))?;
        let bits = bits.checked_shr(skipped * BITS_PER_BYTE).unwrap_or(0) & mask(size);
        Ok(Self {
            start: from,
            size,
            value: Value::Bits(bits),
        })
    }
}

/// The values of one region, in the order of their offsets; no two lie over the same byte.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pieces {
    pieces: Vec<Piece>,
}

impl Pieces {
    /// The place of the first piece that ends after `offset`.
    fn first_after(&self, offset: i64) -> usize {
        self.pieces.partition_point(|piece| piece.end() <= offset)
    }

    /// Writes `value` of `size` bytes at `offset`. Bits a write covers in part keep the rest; an
    /// address or other value a write covers in part is gone.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Size`] for a size of 0 or over 16 bytes.
    pub fn write(&mut self, offset: i64, size: u32, value: Value) -> Result<(), MachineError> {
        if size == 0 || size > VECTOR {
            return Err(MachineError::Size(size));
        }
        if size == VECTOR && !matches!(value, Value::Bits(_) | Value::Flags(_)) {
            let qword = i64::from(QWORD);
            self.write(offset, QWORD, value.half(0)?)?;
            return self.write(offset + qword, QWORD, value.half(1)?);
        }
        let written = Piece {
            start: offset,
            size,
            value: match value {
                Value::Bits(bits) => Value::Bits(bits & mask(size)),
                other => other,
            },
        };
        let first = self.first_after(offset);
        let covered = self.pieces[first..]
            .iter()
            .take_while(|piece| piece.start < written.end())
            .count();
        let Some(last) = covered.checked_sub(1).map(|more| self.pieces[first + more]) else {
            self.pieces.insert(first, written);
            return Ok(());
        };
        let before = self.pieces[first];
        let kept_before = match before.value {
            Value::Bits(bits) if before.start < offset => {
                Some(before.bits_between(bits, before.start, offset)?)
            }
            _ => None,
        };
        let kept_after = match last.value {
            Value::Bits(bits) if last.end() > written.end() => {
                Some(last.bits_between(bits, written.end(), last.end())?)
            }
            _ => None,
        };
        if covered == 1 && kept_before.is_none() && kept_after.is_none() {
            self.pieces[first] = written;
            return Ok(());
        }
        self.pieces.splice(
            first..first + covered,
            kept_before.into_iter().chain([written]).chain(kept_after),
        );
        Ok(())
    }

    /// Writes raw bytes at `offset`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] as [`Pieces::write`] does.
    pub fn write_bytes(&mut self, offset: i64, bytes: &[u8]) -> Result<(), MachineError> {
        let chunk = usize::try_from(VECTOR).unwrap_or(usize::MAX);
        for (number, part) in bytes.chunks(chunk).enumerate() {
            let mut wide = [0u8; 16];
            wide[..part.len()].copy_from_slice(part);
            let at =
                offset + i64::try_from(number * chunk).map_err(|_| MachineError::Offset(offset))?;
            let size = u32::try_from(part.len()).map_err(|_| MachineError::Offset(offset))?;
            self.write(at, size, Value::Bits(u128::from_le_bytes(wide)))?;
        }
        Ok(())
    }

    /// Reads `size` bytes at `offset`: a whole value written there, or bits from the bits
    /// written over those bytes (bytes never written are 0).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when the bytes cover part of an address or other
    /// value that is not bits.
    pub fn read(&self, offset: i64, size: u32) -> Result<Value, MachineError> {
        if size == 0 || size > VECTOR {
            return Err(MachineError::Size(size));
        }
        let end = offset + i64::from(size);
        if size == VECTOR
            && self
                .covered(offset, end)
                .any(|piece| !matches!(piece.value, Value::Bits(_)))
        {
            let qword = i64::from(QWORD);
            return Value::of_halves(self.read(offset, QWORD)?, self.read(offset + qword, QWORD)?);
        }
        let mut bits = 0u128;
        for piece in self.covered(offset, end) {
            let Value::Bits(held) = piece.value else {
                if piece.start == offset {
                    return piece.value.part(0, size);
                }
                return Err(MachineError::PartOfAddress(piece.value));
            };
            bits |= if piece.start >= offset {
                let shift = u32::try_from(piece.start - offset)
                    .map_err(|_| MachineError::Offset(piece.start))?;
                held.checked_shl(shift * BITS_PER_BYTE).unwrap_or(0)
            } else {
                let shift = u32::try_from(offset - piece.start)
                    .map_err(|_| MachineError::Offset(offset))?;
                held.checked_shr(shift * BITS_PER_BYTE).unwrap_or(0)
            };
        }
        Ok(Value::Bits(bits & mask(size)))
    }

    /// The values of the `size` bytes from `offset`, each with its offset from `offset` and its
    /// size: whole values that lie inside, and the inside bytes of bits that lie across an end.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when an end cuts an address or other value that
    /// is not bits.
    pub fn range(&self, offset: i64, size: u32) -> Result<Vec<PlacedValue>, MachineError> {
        let end = offset + i64::from(size);
        let mut values = Vec::new();
        for piece in self.covered(offset, end) {
            let (from, to) = (piece.start.max(offset), piece.end().min(end));
            let inside = u32::try_from(to - from).map_err(|_| MachineError::Offset(from))?;
            let value = if inside == piece.size {
                piece.value
            } else {
                piece.value.part(from - piece.start, inside)?
            };
            values.push((from - offset, inside, value));
        }
        Ok(values)
    }

    /// The pieces over the bytes from `offset` to `end`.
    fn covered(&self, offset: i64, end: i64) -> impl Iterator<Item = &Piece> {
        self.pieces[self.first_after(offset)..]
            .iter()
            .take_while(move |piece| piece.start < end)
    }

    /// Forgets every value.
    pub fn clear(&mut self) {
        self.pieces.clear();
    }
}

/// The bytes of a page.
const PAGE: i64 = 0x200;

/// Memory in pages of [`PAGE`] bytes, by block and page. The pages of the machine it was cloned
/// from are shared until the code writes to them, so a player of a template holds only what its
/// own code made or changed.
#[derive(Debug, Clone, Default)]
struct Pages {
    shared: Arc<FxHashMap<(u32, i64), Pieces>>,
    /// This machine's own pages, and its own copies of shared ones.
    own: FxHashMap<(u32, i64), Pieces>,
}

/// Pages of a machine, each by its block and number.
type ChangedPages = Vec<((u32, i64), Pieces)>;

/// What a heap holds past the one it was cloned from ([`Heap::changes`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeapChanges {
    /// The first allocation the clone made: the same number in every clone of one template.
    first: u32,
    next: u32,
    pages: ChangedPages,
    freed: Vec<u32>,
    ends: Vec<(u32, i64)>,
}

/// The bytes of `size` from `offset`, cut at the ends of the pages.
fn cuts(offset: i64, size: u32) -> impl Iterator<Item = (i64, u32)> {
    let end = offset + i64::from(size);
    std::iter::successors(Some(offset), move |at| {
        let next = (at.div_euclid(PAGE) + 1) * PAGE;
        (next < end).then_some(next)
    })
    .map(move |at| {
        let next = ((at.div_euclid(PAGE) + 1) * PAGE).min(end);
        (at, u32::try_from(next - at).unwrap_or(size))
    })
}

impl Pages {
    /// The page of `block` with the byte `offset`; `None` for one nothing wrote to.
    fn page(&self, block: u32, offset: i64) -> Option<&Pieces> {
        let key = (block, offset.div_euclid(PAGE));
        self.own.get(&key).or_else(|| self.shared.get(&key))
    }

    /// The page of `block` with the byte `offset`, to write.
    fn page_mut(&mut self, block: u32, offset: i64) -> &mut Pieces {
        let key = (block, offset.div_euclid(PAGE));
        self.own
            .entry(key)
            .or_insert_with(|| self.shared.get(&key).cloned().unwrap_or_default())
    }

    fn read(&self, block: u32, offset: i64, size: u32) -> Result<Value, MachineError> {
        if offset.rem_euclid(PAGE) + i64::from(size) <= PAGE {
            return self
                .page(block, offset)
                .map_or(Ok(Value::Bits(0)), |page| page.read(offset, size));
        }
        let mut both = Pieces::default();
        for (from, held, value) in self.range(block, offset, size)? {
            both.write(from, held, value)?;
        }
        both.read(0, size)
    }

    fn range(&self, block: u32, offset: i64, size: u32) -> Result<Vec<PlacedValue>, MachineError> {
        let mut values = Vec::new();
        for (at, count) in cuts(offset, size) {
            if let Some(page) = self.page(block, at) {
                let held = page.range(at, count)?.into_iter();
                values.extend(held.map(|(from, held, value)| (at - offset + from, held, value)));
            }
        }
        Ok(values)
    }

    fn write(
        &mut self,
        block: u32,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Result<(), MachineError> {
        if offset.rem_euclid(PAGE) + i64::from(size) <= PAGE {
            return self.page_mut(block, offset).write(offset, size, value);
        }
        for (at, count) in cuts(offset, size) {
            let from = at - offset;
            let part = value.part(from, count)?;
            self.page_mut(block, at).write(at, count, part)?;
        }
        Ok(())
    }

    /// The pages that differ from the shared ones, by block and page.
    fn changed(&self) -> ChangedPages {
        self.own
            .iter()
            .filter(|(key, page)| self.shared.get(key) != Some(*page))
            .map(|(key, page)| (*key, page.clone()))
            .collect()
    }

    fn share(&mut self) {
        let mut all = std::mem::take(&mut self.shared).as_ref().clone();
        all.extend(self.own.drain());
        self.shared = Arc::new(all);
    }
}

/// The heap of a machine: its allocations by number. A clone of the machine shares what it does
/// not change.
#[derive(Debug, Clone, Default)]
pub struct Heap {
    pages: Pages,
    /// The numbers of the allocations this machine freed that the shared pages have.
    freed: FxHashSet<u32>,
    /// The end of the bytes written in each of this machine's own allocations.
    ends: FxHashMap<u32, i64>,
    /// The number of its first own allocation, and of the next one.
    first: u32,
    next: u32,
}

impl Heap {
    /// A new allocation.
    pub fn allocate(&mut self) -> u32 {
        let number = self.next;
        self.next = self.next.wrapping_add(1);
        self.ends.insert(number, 0);
        number
    }

    /// Whether the allocation `number` is there.
    fn holds(&self, number: u32) -> bool {
        if number < self.first {
            !self.freed.contains(&number)
        } else {
            self.ends.contains_key(&number)
        }
    }

    /// Frees the allocation `number`; whether it was there.
    pub fn free(&mut self, number: u32) -> bool {
        if number < self.first {
            return self.freed.insert(number);
        }
        let Some(end) = self.ends.remove(&number) else {
            return false;
        };
        for page in 0..=end.div_euclid(PAGE) {
            self.pages.own.remove(&(number, page));
        }
        true
    }

    /// Reads as [`Pieces::read`] does; `None` for no allocation.
    pub fn read(&self, number: u32, offset: i64, size: u32) -> Option<Result<Value, MachineError>> {
        self.holds(number)
            .then(|| self.pages.read(number, offset, size))
    }

    /// The values of a range, as [`Pieces::range`] gives them; `None` for no allocation.
    pub fn range(
        &self,
        number: u32,
        offset: i64,
        size: u32,
    ) -> Option<Result<Vec<PlacedValue>, MachineError>> {
        self.holds(number)
            .then(|| self.pages.range(number, offset, size))
    }

    /// Writes as [`Pieces::write`] does; `None` for no allocation.
    pub fn write(
        &mut self,
        number: u32,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Option<Result<(), MachineError>> {
        if number < self.first {
            if self.freed.contains(&number) {
                return None;
            }
        } else {
            let end = self.ends.get_mut(&number)?;
            *end = (*end).max(offset + i64::from(size));
        }
        Some(self.pages.write(number, offset, size, value))
    }

    /// What this heap holds past `template`, which it was cloned from.
    pub fn changes(&self, template: &Self) -> HeapChanges {
        HeapChanges {
            first: self.first,
            next: self.next,
            pages: self.pages.changed(),
            freed: self.freed.difference(&template.freed).copied().collect(),
            ends: self
                .ends
                .iter()
                .map(|(number, end)| (*number, *end))
                .collect(),
        }
    }

    /// Puts `changes` on this fresh clone of a template; `false`, and nothing changed, when they
    /// come from another template.
    pub fn apply(&mut self, changes: HeapChanges) -> bool {
        if changes.first != self.first {
            return false;
        }
        self.next = changes.next;
        self.pages.own = changes.pages.into_iter().collect();
        self.freed.extend(changes.freed);
        self.ends = changes.ends.into_iter().collect();
        true
    }

    /// Shares every allocation with the clones made from here on.
    pub fn share(&mut self) {
        let freed = &self.freed;
        let shared = Arc::make_mut(&mut self.pages.shared);
        shared.retain(|(number, _), _| !freed.contains(number));
        self.pages.share();
        // A number that was freed is never given again.
        let own = self.first..self.next;
        self.freed
            .extend(own.filter(|number| !self.ends.contains_key(number)));
        self.ends = FxHashMap::default();
        self.first = self.next;
    }
}

/// The block of the program's data in its pages.
const PROGRAM: u32 = 0;

/// The program's data as a machine holds it. A page no code touched yet is not there.
#[derive(Debug, Clone, Default)]
pub struct ProgramPages(Pages);

impl ProgramPages {
    /// The first byte and the end of each page of `size` bytes from `offset` that is not there.
    pub fn missing(&self, offset: i64, size: u32) -> Vec<(i64, i64)> {
        cuts(offset, size)
            .filter(|(at, _)| self.0.page(PROGRAM, *at).is_none())
            .map(|(at, _)| {
                let page = at.div_euclid(PAGE) * PAGE;
                (page, page + PAGE)
            })
            .collect()
    }

    /// Reads as [`Pieces::read`] does.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] as [`Pieces::read`] does.
    pub fn read(&self, offset: i64, size: u32) -> Result<Value, MachineError> {
        self.0.read(PROGRAM, offset, size)
    }

    /// Writes as [`Pieces::write`] does.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] as [`Pieces::write`] does, or for an address that lies over the
    /// end of a page.
    pub fn write(&mut self, offset: i64, size: u32, value: Value) -> Result<(), MachineError> {
        self.0.write(PROGRAM, offset, size, value)
    }

    /// Puts the program's own `bytes` in the page of `offset`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] as [`Pieces::write_bytes`] does.
    pub fn load(&mut self, offset: i64, bytes: &[u8]) -> Result<(), MachineError> {
        self.0.page_mut(PROGRAM, offset).write_bytes(offset, bytes)
    }

    /// The pages that differ from those of the machine it was cloned from.
    pub fn changes(&self) -> Vec<((u32, i64), Pieces)> {
        self.0.changed()
    }

    /// Puts the changed pages `pages` on this fresh clone.
    pub fn apply(&mut self, pages: Vec<((u32, i64), Pieces)>) {
        self.0.own = pages.into_iter().collect();
    }

    /// Shares every page with the clones made from here on.
    pub fn share(&mut self) {
        self.0.share();
    }
}

/// Byte ranges, merged where they touch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spans {
    /// The start and the end of each, in order.
    spans: Vec<(i64, i64)>,
}

impl Spans {
    /// Adds `size` bytes from `offset`.
    pub fn add(&mut self, offset: i64, size: u32) {
        let (start, end) = (offset, offset + i64::from(size));
        let first = self.spans.partition_point(|(_, held)| *held < start);
        let touching = self.spans[first..]
            .iter()
            .take_while(|(held, _)| *held <= end)
            .count();
        let Some(last) = touching.checked_sub(1).map(|more| self.spans[first + more]) else {
            self.spans.insert(first, (start, end));
            return;
        };
        self.spans[first] = (start.min(self.spans[first].0), end.max(last.1));
        self.spans.drain(first + 1..first + touching);
    }

    /// Whether every one of `size` bytes from `offset` is in a span.
    #[must_use]
    pub fn holds(&self, offset: i64, size: u32) -> bool {
        let after = self.spans.partition_point(|(start, _)| *start <= offset);
        after > 0 && self.spans[after - 1].1 >= offset + i64::from(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slayer_script::value::{Address, Region};

    fn address() -> Value {
        Value::Address(Address {
            region: Region::Object(1),
            offset: 0x40,
        })
    }

    #[test]
    fn bits_read_back_across_writes() {
        let mut memory = Pieces::default();
        memory
            .write(0, 8, Value::Bits(0x1122_3344_5566_7788))
            .unwrap();
        memory.write(2, 2, Value::Bits(0xaabb)).unwrap();
        assert_eq!(
            memory.read(0, 8).unwrap(),
            Value::Bits(0x1122_3344_aabb_7788)
        );
        assert_eq!(memory.read(4, 4).unwrap(), Value::Bits(0x1122_3344));
        assert_eq!(memory.read(6, 4).unwrap(), Value::Bits(0x1122));
    }

    #[test]
    fn an_address_reads_back_whole_only() {
        let mut memory = Pieces::default();
        memory.write(8, 8, address()).unwrap();
        assert_eq!(memory.read(8, 8).unwrap(), address());
        assert!(memory.read(12, 4).is_err());
        memory.write(12, 4, Value::Bits(7)).unwrap();
        assert_eq!(memory.read(8, 8).unwrap(), Value::Bits(7 << 32));
    }

    /// A clone reads what its template held, and neither sees what the other writes after it.
    #[test]
    fn a_clone_shares_the_memory_until_it_writes() {
        const OLD: Value = Value::Bits(1);
        const NEW: Value = Value::Bits(2);
        let read = |heap: &Heap, number| heap.read(number, PAGE, 8).map(Result::unwrap);
        let mut heap = Heap::default();
        let (first, second, gone) = (heap.allocate(), heap.allocate(), heap.allocate());
        heap.write(first, PAGE, 8, OLD).unwrap().unwrap();
        assert!(heap.free(gone));
        heap.share();
        let mut clone = heap.clone();
        assert!(clone.pages.own.is_empty() && read(&clone, gone).is_none());
        clone.write(first, PAGE, 8, NEW).unwrap().unwrap();
        assert!(clone.free(second) && !clone.free(second));
        assert!(clone.write(second, 0, 8, NEW).is_none());
        let third = clone.allocate();
        clone.write(third, PAGE, 8, NEW).unwrap().unwrap();
        assert_eq!(read(&clone, first), Some(NEW));
        assert_eq!(read(&heap, first), Some(OLD));
        assert_eq!(
            (read(&clone, second), read(&heap, second)),
            (None, Some(Value::Bits(0)))
        );
        assert!(clone.free(third) && read(&clone, third).is_none());
        assert_eq!(clone.pages.own.len(), 1);
    }

    /// Bits that lie over the end of a page read back whole.
    #[test]
    fn a_page_end_cuts_no_bits() {
        const BITS: Value = Value::Bits(0x1122_3344_5566_7788);
        let mut program = ProgramPages::default();
        program.write(PAGE - 4, 8, BITS).unwrap();
        assert_eq!(program.read(PAGE - 4, 8).unwrap(), BITS);
        assert_eq!(program.missing(0, 3 * PAGE as u32), [(2 * PAGE, 3 * PAGE)]);
    }

    #[test]
    fn spans_merge_where_they_touch() {
        let mut spans = Spans::default();
        spans.add(0, 4);
        spans.add(8, 4);
        assert!(!spans.holds(2, 8));
        spans.add(4, 4);
        assert!(spans.holds(2, 8) && spans.holds(0, 12) && !spans.holds(0, 13));
    }

    #[test]
    fn bytes_read_back_at_any_offset() {
        let mut memory = Pieces::default();
        memory.write_bytes(0x10, &[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(memory.read(0x11, 2).unwrap(), Value::Bits(0x0302));
        assert_eq!(memory.read(0x13, 2).unwrap(), Value::Bits(0x0504));
    }

    #[test]
    fn a_vector_over_a_pointer_keeps_both_halves() {
        let mut memory = Pieces::default();
        memory.write(0, QWORD, address()).unwrap();
        memory.write(8, QWORD, Value::Bits(7)).unwrap();
        let vector = memory.read(0, VECTOR).unwrap();
        assert_eq!(vector.part(0, QWORD).unwrap(), address());
        assert_eq!(vector.part(8, QWORD).unwrap(), Value::Bits(7));
        memory.write(0x20, VECTOR, vector).unwrap();
        assert_eq!(memory.read(0x20, QWORD).unwrap(), address());
        assert_eq!(memory.read(0x28, QWORD).unwrap(), Value::Bits(7));
        memory.write(0x40, VECTOR, address()).unwrap();
        assert_eq!(memory.read(0x48, QWORD).unwrap(), Value::Bits(0));
    }

    #[test]
    fn a_range_gives_whole_values_and_cut_bits() {
        let mut memory = Pieces::default();
        memory.write(0, 4, Value::Bits(0x4433_2211)).unwrap();
        memory.write(8, 8, address()).unwrap();
        assert_eq!(
            memory.range(2, 0x20).unwrap(),
            vec![(0, 2, Value::Bits(0x4433)), (6, 8, address())]
        );
        assert!(memory.range(10, 4).is_err());
    }
}
