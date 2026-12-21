// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory the machine keeps itself (a function's stack, built-in allocations, the program's data,
//! the thread's data): values by offset, so an address written to memory reads back as an
//! address.

use std::collections::BTreeMap;

use super::MachineError;
use super::value::{QWORD, VECTOR, Value, mask};

const BITS_PER_BYTE: u32 = 8;

/// The values of one region, by offset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pieces {
    pieces: BTreeMap<i64, (u32, Value)>,
}

impl Pieces {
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
        let end = offset + i64::from(size);
        let touched: Vec<(i64, (u32, Value))> = self
            .pieces
            .range(..end)
            .rev()
            .take_while(|(start, (held, _))| *start + i64::from(*held) > offset - i64::from(VECTOR))
            .filter(|(start, (held, _))| *start + i64::from(*held) > offset)
            .map(|(start, piece)| (*start, *piece))
            .collect();
        for (start, (held, old)) in touched {
            self.pieces.remove(&start);
            let Value::Bits(bits) = old else { continue };
            if start < offset {
                let kept =
                    u32::try_from(offset - start).map_err(|_| MachineError::Offset(offset))?;
                self.pieces
                    .insert(start, (kept, Value::Bits(bits & mask(kept))));
            }
            let old_end = start + i64::from(held);
            if old_end > end {
                let skipped = u32::try_from(end - start).map_err(|_| MachineError::Offset(end))?;
                let kept = u32::try_from(old_end - end).map_err(|_| MachineError::Offset(end))?;
                let rest = bits.checked_shr(skipped * BITS_PER_BYTE).unwrap_or(0) & mask(kept);
                self.pieces.insert(end, (kept, Value::Bits(rest)));
            }
        }
        let value = match value {
            Value::Bits(bits) => Value::Bits(bits & mask(size)),
            other => other,
        };
        self.pieces.insert(offset, (size, value));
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
                .any(|(_, _, value)| !matches!(value, Value::Bits(_)))
        {
            let qword = i64::from(QWORD);
            return Value::of_halves(self.read(offset, QWORD)?, self.read(offset + qword, QWORD)?);
        }
        if let Some((_, value)) = self.pieces.get(&offset)
            && !matches!(value, Value::Bits(_))
        {
            return value.part(0, size);
        }
        let mut bits = 0u128;
        for (start, held, value) in self.covered(offset, end) {
            let Value::Bits(piece) = value else {
                return Err(MachineError::PartOfAddress(value));
            };
            let piece = piece & mask(held);
            let placed = if start >= offset {
                let shift =
                    u32::try_from(start - offset).map_err(|_| MachineError::Offset(start))?;
                piece.checked_shl(shift * BITS_PER_BYTE).unwrap_or(0)
            } else {
                let shift =
                    u32::try_from(offset - start).map_err(|_| MachineError::Offset(offset))?;
                piece.checked_shr(shift * BITS_PER_BYTE).unwrap_or(0)
            };
            bits |= placed;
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
    pub fn range(&self, offset: i64, size: u32) -> Result<Vec<(i64, u32, Value)>, MachineError> {
        let end = offset + i64::from(size);
        let mut values = Vec::new();
        for (start, held, value) in self.covered(offset, end) {
            let (from, to) = (start.max(offset), (start + i64::from(held)).min(end));
            let inside = u32::try_from(to - from).map_err(|_| MachineError::Offset(from))?;
            let value = if inside == held {
                value
            } else {
                value.part(from - start, inside)?
            };
            values.push((from - offset, inside, value));
        }
        Ok(values)
    }

    /// The values written over the bytes from `offset` to `end`: (start, size, value).
    fn covered(&self, offset: i64, end: i64) -> impl Iterator<Item = (i64, u32, Value)> + '_ {
        self.pieces
            .range(offset - i64::from(VECTOR) + 1..end)
            .filter(move |(start, (held, _))| **start + i64::from(*held) > offset)
            .map(|(start, (held, value))| (*start, *held, *value))
    }

    /// Forgets every value.
    pub fn clear(&mut self) {
        self.pieces.clear();
    }
}

/// Byte ranges, merged where they touch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spans {
    /// End by start.
    spans: BTreeMap<i64, i64>,
}

impl Spans {
    /// Adds `size` bytes from `offset`.
    pub fn add(&mut self, offset: i64, size: u32) {
        let (mut start, mut end) = (offset, offset + i64::from(size));
        let touching: Vec<(i64, i64)> = self
            .spans
            .range(..=end)
            .rev()
            .take_while(|(_, held_end)| **held_end >= start)
            .map(|(held_start, held_end)| (*held_start, *held_end))
            .collect();
        for (held_start, held_end) in touching {
            self.spans.remove(&held_start);
            start = start.min(held_start);
            end = end.max(held_end);
        }
        self.spans.insert(start, end);
    }

    /// Whether every one of `size` bytes from `offset` is in a span.
    #[must_use]
    pub fn holds(&self, offset: i64, size: u32) -> bool {
        self.spans
            .range(..=offset)
            .next_back()
            .is_some_and(|(_, end)| *end >= offset + i64::from(size))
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
