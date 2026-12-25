// SPDX-License-Identifier: AGPL-3.0-or-later
//! Memory the machine keeps itself (a function's stack, built-in allocations, the program's data,
//! the thread's data): bytes in pages, and next to them the values that are no bits, so an
//! address written to memory reads back as an address.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::value::{QWORD, VECTOR, Value, mask, word_mask};

/// A value of a range of memory: its place, its size in bytes and the value.
type PlacedValue = (i64, u32, Value);

const BITS_PER_BYTE: u32 = 8;
/// The bytes of a page.
const PAGE: i64 = 0x200;
const PAGE_BYTES: usize = PAGE as usize;
const QWORD_BYTES: usize = QWORD as usize;
const VECTOR_BYTES: usize = VECTOR as usize;

/// A value that is no bits, and the bytes it lies over.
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

    fn is_over(&self, from: i64, to: i64) -> bool {
        self.start < to && from < self.end()
    }
}

/// Memory with bytes and values that are no bits.
trait Held {
    /// The first value that is no bits over the bytes from `from` to `to`.
    fn first_value(&self, from: i64, to: i64) -> Option<Piece>;

    /// The `size` bytes from `from`; 0 for the bytes under a value that is no bits.
    fn bits(&self, from: i64, size: u32) -> u128;

    /// Reads as [`Pieces::read`] does, where a value that is no bits may lie.
    fn read_values(&self, offset: i64, size: u32) -> Result<Value, MachineError> {
        match self.first_value(offset, offset + i64::from(size)) {
            None => Ok(Value::Bits(self.bits(offset, size))),
            Some(_) if size == VECTOR => Value::of_halves(
                self.read_values(offset, QWORD)?,
                self.read_values(offset + i64::from(QWORD), QWORD)?,
            ),
            Some(piece) if piece.start == offset => piece.value.part(0, size),
            Some(piece) => Err(MachineError::PartOfAddress(piece.value)),
        }
    }

    /// The values of the `size` bytes from `offset`, each with its offset from `offset` and its
    /// size: whole values that lie inside, and the bytes between them as bits. Bits that are 0
    /// are left out.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when an end cuts an address or other value that
    /// is not bits.
    fn range(&self, offset: i64, size: u32) -> Result<Vec<PlacedValue>, MachineError> {
        let end = offset + i64::from(size);
        let mut values = Vec::new();
        let mut at = offset;
        while at < end {
            let next = self.first_value(at, end);
            let bits_end = next.map_or(end, |piece| piece.start);
            while at < bits_end {
                let count = (bits_end - at).min(i64::from(VECTOR)) as u32;
                let bits = self.bits(at, count);
                if bits != 0 {
                    values.push((at - offset, count, Value::Bits(bits)));
                }
                at += i64::from(count);
            }
            if let Some(piece) = next {
                let to = piece.end().min(end);
                let inside = (to - at) as u32;
                let value = if inside == piece.size {
                    piece.value
                } else {
                    piece.value.part(at - piece.start, inside)?
                };
                values.push((at - offset, inside, value));
                at = to;
            }
        }
        Ok(values)
    }
}

/// A page. The bytes under a value that is no bits are 0, so a read that meets no such value
/// takes the bytes as they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "PageParts", try_from = "PageParts")]
struct Page {
    bytes: [u8; PAGE_BYTES],
    /// The qwords that hold a value that is no bits and is a qword, one bit for each.
    whole: u64,
    /// These values, in the order of their places.
    wholes: Vec<Value>,
    /// The values that are no bits and lie in another way, in the order of their places.
    others: Vec<Piece>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            bytes: [0; PAGE_BYTES],
            whole: 0,
            wholes: Vec::new(),
            others: Vec::new(),
        }
    }
}

/// A page on its way to the next sim: its bytes and its values that are no bits.
#[derive(Serialize, Deserialize)]
struct PageParts {
    bytes: Vec<u8>,
    values: Vec<Piece>,
}

impl From<Page> for PageParts {
    fn from(page: Page) -> Self {
        let mut values = Vec::with_capacity(page.wholes.len() + page.others.len());
        let mut at = 0;
        while at < PAGE
            && let Some(piece) = page.first_value(at, PAGE)
        {
            values.push(piece);
            at = piece.end();
        }
        Self {
            bytes: page.bytes.to_vec(),
            values,
        }
    }
}

impl TryFrom<PageParts> for Page {
    type Error = MachineError;

    fn try_from(parts: PageParts) -> Result<Self, MachineError> {
        let mut page = Self {
            bytes: parts
                .bytes
                .try_into()
                .map_err(|_| MachineError::Size(PAGE as u32))?,
            ..Self::default()
        };
        for piece in parts.values {
            let at = usize::try_from(piece.start)
                .ok()
                .filter(|_| piece.size > 0 && piece.size <= VECTOR && piece.end() <= PAGE)
                .ok_or(MachineError::Offset(piece.start))?;
            page.write(at, piece.size, piece.value);
        }
        Ok(page)
    }
}

impl Held for Page {
    fn first_value(&self, from: i64, to: i64) -> Option<Piece> {
        let whole = self.whole & qwords_over(from as usize, (to - from) as usize);
        let whole = (whole != 0).then(|| {
            let slot = whole.trailing_zeros();
            Piece {
                start: i64::from(slot * QWORD),
                size: QWORD,
                value: self.wholes[self.rank(slot)],
            }
        });
        let other = self.others.iter().find(|piece| piece.is_over(from, to));
        match (whole, other) {
            (Some(whole), Some(other)) if other.start < whole.start => Some(*other),
            (None, other) => other.copied(),
            (whole, _) => whole,
        }
    }

    #[inline]
    fn bits(&self, from: i64, size: u32) -> u128 {
        let bytes = &self.bytes[from as usize..];
        let wide = bytes.first_chunk().copied().unwrap_or_else(|| {
            let mut wide = [0; VECTOR_BYTES];
            wide[..bytes.len()].copy_from_slice(bytes);
            wide
        });
        u128::from_le_bytes(wide) & mask(size)
    }
}

/// The qwords of a page that the `size` bytes from `at` touch, one bit for each.
#[inline]
const fn qwords_over(at: usize, size: usize) -> u64 {
    let first = at / QWORD_BYTES;
    let last = (at + size - 1) / QWORD_BYTES;
    (u64::MAX >> (u64::BITS as usize - 1 - (last - first))) << first
}

/// What a read of up to eight bytes finds when it lies in one page.
#[derive(Debug, Clone, Copy)]
pub enum Found<'p> {
    /// Bits.
    Bits(u64),
    /// A value that is no bits, whole.
    Whole(&'p Value),
}

impl Page {
    /// What `size` bytes at `at` hold; `None` where only [`Page::read`] tells.
    #[inline]
    fn find(&self, at: usize, size: u32) -> Option<Found<'_>> {
        if size == 0 || size > QWORD {
            return None;
        }
        if self.is_bits(at, size) {
            let bytes = self.bytes[at..].first_chunk()?;
            return Some(Found::Bits(u64::from_le_bytes(*bytes) & word_mask(size)));
        }
        let slot = whole_slot(at, size).filter(|slot| self.whole >> slot & 1 == 1)?;
        Some(Found::Whole(&self.wholes[self.rank(slot)]))
    }

    /// Forgets all it holds.
    fn clear(&mut self) {
        self.bytes.fill(0);
        self.whole = 0;
        self.wholes.clear();
        self.others.clear();
    }

    /// The number of the values of [`Page::wholes`] before qword `slot`.
    #[inline]
    fn rank(&self, slot: u32) -> usize {
        (self.whole & ((1 << slot) - 1)).count_ones() as usize
    }

    /// Whether only bits lie over the `size` bytes from `at`.
    #[inline]
    fn is_bits(&self, at: usize, size: u32) -> bool {
        self.whole & qwords_over(at, size as usize) == 0 && self.others.is_empty()
    }

    /// Reads as [`Pieces::read`] does.
    #[inline]
    fn read(&self, at: usize, size: u32) -> Result<Value, MachineError> {
        if size == 0 || size > VECTOR {
            return Err(MachineError::Size(size));
        }
        if self.is_bits(at, size) {
            return Ok(Value::Bits(self.bits(at as i64, size)));
        }
        if let Some(slot) = whole_slot(at, size)
            && self.whole >> slot & 1 == 1
        {
            return Ok(self.wholes[self.rank(slot)]);
        }
        self.read_values(at as i64, size)
    }

    /// Writes `value` of `size` bytes at `at`, all in this page.
    #[inline]
    fn write(&mut self, at: usize, size: u32, value: Value) {
        let bits = match value {
            Value::Bits(bits) => bits,
            value => return self.write_value(at, size, value),
        };
        if !self.is_bits(at, size) {
            self.forget_values(at, size);
        }
        let bytes = &mut self.bytes[at..];
        let from = bits.to_le_bytes();
        // One store for each usual size.
        match size {
            1 => bytes[0] = from[0],
            2 => bytes[..2].copy_from_slice(&from[..2]),
            4 => bytes[..4].copy_from_slice(&from[..4]),
            QWORD => bytes[..QWORD_BYTES].copy_from_slice(&from[..QWORD_BYTES]),
            VECTOR => bytes[..VECTOR_BYTES].copy_from_slice(&from),
            size => bytes[..size as usize].copy_from_slice(&from[..size as usize]),
        }
    }

    /// Writes `value`, which is no bits.
    fn write_value(&mut self, at: usize, size: u32, value: Value) {
        let slot = whole_slot(at, size);
        if let Some(slot) = slot
            && self.whole >> slot & 1 == 1
        {
            let rank = self.rank(slot);
            self.wholes[rank] = value;
            return;
        }
        self.forget_values(at, size);
        self.bytes[at..at + size as usize].fill(0);
        if let Some(slot) = slot {
            self.wholes.insert(self.rank(slot), value);
            self.whole |= 1 << slot;
        } else {
            let start = at as i64;
            let place = self.others.partition_point(|piece| piece.start < start);
            self.others.insert(place, Piece { start, size, value });
        }
    }

    /// Forgets each value that is no bits over the `size` bytes from `at`.
    fn forget_values(&mut self, at: usize, size: u32) {
        let mut over = self.whole & qwords_over(at, size as usize);
        while over != 0 {
            let slot = over.trailing_zeros();
            self.wholes.remove(self.rank(slot));
            self.whole &= !(1 << slot);
            over &= over - 1;
        }
        let (from, to) = (at as i64, at as i64 + i64::from(size));
        self.others.retain(|piece| !piece.is_over(from, to));
    }
}

/// The qword of a page that `size` bytes at `at` are, when they are one.
#[inline]
const fn whole_slot(at: usize, size: u32) -> Option<u32> {
    if size == QWORD && at.is_multiple_of(QWORD_BYTES) {
        Some((at / QWORD_BYTES) as u32)
    } else {
        None
    }
}

/// The page with the byte `offset`, and the byte's place in it.
#[inline]
const fn place_of(offset: i64) -> (i64, usize) {
    (offset.div_euclid(PAGE), offset.rem_euclid(PAGE) as usize)
}

/// `value` as two qwords, when memory holds it so: a value of a vector's size that is no bits.
fn halves_of(size: u32, value: Value) -> Result<Option<[Value; 2]>, MachineError> {
    if size == VECTOR && !matches!(value, Value::Bits(_) | Value::Flags(_)) {
        return Ok(Some([value.half(0)?, value.half(1)?]));
    }
    Ok(None)
}

/// The values of one region.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pieces {
    /// The pages, by number, in order.
    pages: Vec<(i64, Box<Page>)>,
    /// The values that are no bits and lie over the end of a page, in the order of their places.
    across: Vec<Piece>,
}

impl Held for Pieces {
    fn first_value(&self, from: i64, to: i64) -> Option<Piece> {
        let across = self.across.iter().find(|piece| piece.is_over(from, to));
        let inside = cuts(from, (to - from) as u32).find_map(|(at, count)| {
            let (number, at) = place_of(at);
            let piece = self
                .page(number)?
                .first_value(at as i64, at as i64 + i64::from(count))?;
            Some(Piece {
                start: number * PAGE + piece.start,
                ..piece
            })
        });
        match (inside, across) {
            (Some(inside), Some(across)) if across.start < inside.start => Some(*across),
            (None, across) => across.copied(),
            (inside, _) => inside,
        }
    }

    fn bits(&self, from: i64, size: u32) -> u128 {
        cuts(from, size).fold(0, |bits, (at, count)| {
            let (number, place) = place_of(at);
            let held = self
                .page(number)
                .map_or(0, |page| page.bits(place as i64, count));
            bits | held << ((at - from) as u32 * BITS_PER_BYTE)
        })
    }
}

impl Pieces {
    /// Writes `value` of `size` bytes at `offset`. Bits a write covers in part keep the rest; an
    /// address or other value a write covers in part is gone.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Size`] for a size of 0 or over 16 bytes.
    pub fn write(&mut self, offset: i64, size: u32, value: Value) -> Result<(), MachineError> {
        self.write_with(offset, size, value, &mut SparePages::default())
    }

    /// Writes as [`Pieces::write`] does; the pages it adds come from `spare` first.
    #[inline]
    fn write_with(
        &mut self,
        offset: i64,
        size: u32,
        value: Value,
        spare: &mut SparePages,
    ) -> Result<(), MachineError> {
        if size == 0 || size > VECTOR {
            return Err(MachineError::Size(size));
        }
        if let Some([low, high]) = halves_of(size, value)? {
            self.write_with(offset, QWORD, low, spare)?;
            return self.write_with(offset + i64::from(QWORD), QWORD, high, spare);
        }
        let end = offset + i64::from(size);
        if !self.across.is_empty() {
            self.across.retain(|piece| !piece.is_over(offset, end));
        }
        let (number, at) = place_of(offset);
        if at + size as usize <= PAGE_BYTES {
            self.page_mut(number, spare).write(at, size, value);
            return Ok(());
        }
        // No page holds a value over its end: its bytes there are 0.
        let bits = if let Value::Bits(bits) = value {
            bits
        } else {
            let start = offset;
            let place = self.across.partition_point(|piece| piece.start < start);
            self.across.insert(place, Piece { start, size, value });
            0
        };
        for (from, count) in cuts(offset, size) {
            let (number, at) = place_of(from);
            let part = bits >> ((from - offset) as u32 * BITS_PER_BYTE);
            self.page_mut(number, spare)
                .write(at, count, Value::Bits(part));
        }
        Ok(())
    }

    /// What `size` bytes at `offset` hold; `None` where only [`Pieces::read`] tells.
    #[inline]
    pub fn find(&self, offset: i64, size: u32) -> Option<Found<'_>> {
        let (number, at) = place_of(offset);
        if at + size as usize > PAGE_BYTES || !self.across.is_empty() {
            return None;
        }
        self.page(number)?.find(at, size)
    }

    /// Reads `size` bytes at `offset`: a whole value written there, or bits from the bits
    /// written over those bytes (bytes never written are 0).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when the bytes cover part of an address or other
    /// value that is not bits.
    #[inline]
    pub fn read(&self, offset: i64, size: u32) -> Result<Value, MachineError> {
        if size == 0 || size > VECTOR {
            return Err(MachineError::Size(size));
        }
        let (number, at) = place_of(offset);
        if at + size as usize <= PAGE_BYTES && self.across.is_empty() {
            return self
                .page(number)
                .map_or(Ok(Value::Bits(0)), |page| page.read(at, size));
        }
        self.read_values(offset, size)
    }

    /// The values of a range, as [`Held::range`] gives them.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when an end cuts an address or other value that
    /// is not bits.
    pub fn range(&self, offset: i64, size: u32) -> Result<Vec<PlacedValue>, MachineError> {
        Held::range(self, offset, size)
    }

    /// The place of page `number` in [`Pieces::pages`]; the place to add it at when it is not
    /// there. The pages mostly lie one after another.
    #[inline]
    fn place_of_page(&self, number: i64) -> Result<usize, usize> {
        let first = self.pages.first().map_or(0, |(first, _)| *first);
        let guess = number.wrapping_sub(first) as usize;
        if self
            .pages
            .get(guess)
            .is_some_and(|(held, _)| *held == number)
        {
            return Ok(guess);
        }
        self.pages.binary_search_by_key(&number, |(held, _)| *held)
    }

    #[inline]
    fn page(&self, number: i64) -> Option<&Page> {
        let place = self.place_of_page(number).ok()?;
        Some(&self.pages[place].1)
    }

    #[inline]
    fn page_mut(&mut self, number: i64, spare: &mut SparePages) -> &mut Page {
        let place = self.place_of_page(number).unwrap_or_else(|place| {
            self.pages
                .insert(place, (number, spare.0.pop().unwrap_or_default()));
            place
        });
        &mut self.pages[place].1
    }
}

/// Pages of functions that returned, empty, for the next ones to write to. A clone starts with
/// none.
#[derive(Debug, Default)]
#[expect(
    clippy::vec_box,
    reason = "a page goes from this list to a stack and back as it is, without a copy"
)]
pub struct SparePages(Vec<Box<Page>>);

impl Clone for SparePages {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl SparePages {
    /// Writes to the stack `stack` as [`Pieces::write`] does, with these pages first.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] as [`Pieces::write`] does.
    #[inline]
    pub fn write(
        &mut self,
        stack: &mut Pieces,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Result<(), MachineError> {
        stack.write_with(offset, size, value, self)
    }

    /// Takes the pages of `stack`, whose function returned.
    #[inline]
    pub fn take(&mut self, stack: Pieces) {
        for (_, mut page) in stack.pages {
            page.clear();
            self.0.push(page);
        }
    }
}

/// A page's block and its number in it.
type PageKey = (u32, i64);

/// Pages by block and number.
#[derive(Debug, Clone, Default)]
#[expect(
    clippy::vec_box,
    reason = "a new page moves the list of pages, not the pages"
)]
struct PageSet {
    places: FxHashMap<PageKey, u32>,
    pages: Vec<Box<Page>>,
    /// The places in [`PageSet::pages`] whose page was removed, for the next ones.
    free: Vec<u32>,
}

impl PageSet {
    fn get(&self, key: &PageKey) -> Option<&Page> {
        self.places
            .get(key)
            .map(|place| &*self.pages[*place as usize])
    }

    /// Adds a copy of `page`, or an empty page, at `key`, where none is; its place.
    fn add(&mut self, key: PageKey, page: Option<&Page>) -> u32 {
        let place = if let Some(place) = self.free.pop() {
            let held = &mut self.pages[place as usize];
            match page {
                Some(page) => page.clone_into(held),
                None => held.clear(),
            }
            place
        } else {
            self.pages
                .push(page.cloned().map(Box::new).unwrap_or_default());
            self.pages.len() as u32 - 1
        };
        self.places.insert(key, place);
        place
    }

    fn remove(&mut self, key: &PageKey) {
        self.free.extend(self.places.remove(key));
    }

    fn iter(&self) -> impl Iterator<Item = (&PageKey, &Box<Page>)> {
        self.places
            .iter()
            .map(|(key, place)| (key, &self.pages[*place as usize]))
    }
}

/// How many pages a machine finds without a search.
const RECENT: usize = 64;

/// A page the code used lately.
#[derive(Debug, Clone, Copy)]
struct Recent {
    key: PageKey,
    /// Its place in the machine's own pages, or in the shared ones.
    place: Result<u32, u32>,
}

/// Memory in pages, by block and page. The pages of the machine it was cloned from are shared
/// until the code writes to them, so a player of a template holds only what its own code made or
/// changed.
#[derive(Debug, Clone)]
struct Pages {
    shared: Arc<PageSet>,
    /// This machine's own pages, and its own copies of shared ones.
    own: PageSet,
    /// The pages used lately, each at the slot of its key.
    recent: [Option<Recent>; RECENT],
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            shared: Arc::default(),
            own: PageSet::default(),
            recent: [None; RECENT],
        }
    }
}

/// A page of a machine, by its block and number.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangedPage {
    at: (u32, i64),
    page: Box<Page>,
}

/// What a heap holds past the one it was cloned from ([`Heap::changes`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeapChanges {
    /// The first allocation the clone made: the same number in every clone of one template.
    first: u32,
    next: u32,
    pages: Vec<ChangedPage>,
    freed: Vec<u32>,
    ends: Vec<(u32, i64)>,
}

/// The bytes of `size` from `offset`, cut at the ends of the pages.
#[inline]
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

/// The slot of a page in [`Pages::recent`].
#[inline]
const fn recent_slot((block, number): PageKey) -> usize {
    (block as usize)
        .wrapping_mul(7)
        .wrapping_add(number as usize)
        % RECENT
}

impl Pages {
    /// Page `number` of `block`; `None` for one nothing wrote to.
    #[inline]
    fn page(&self, block: u32, number: i64) -> Option<&Page> {
        let key = (block, number);
        self.own.get(&key).or_else(|| self.shared.get(&key))
    }

    /// Where page `key` lies; `None` for one not used lately.
    #[inline]
    fn recent(&self, key: PageKey) -> Option<Result<u32, u32>> {
        self.recent[recent_slot(key)]
            .filter(|recent| recent.key == key)
            .map(|recent| recent.place)
    }

    /// Where page `key` lies; `None` for one nothing wrote to.
    #[inline]
    fn place(&mut self, key: PageKey) -> Option<Result<u32, u32>> {
        let recent = self.recent(key);
        if recent.is_some() {
            return recent;
        }
        let own = self.own.places.get(&key).map(|place| Ok(*place));
        let place = own.or_else(|| self.shared.places.get(&key).map(|place| Err(*place)))?;
        self.recent[recent_slot(key)] = Some(Recent { key, place });
        Some(place)
    }

    /// Page `number` of `block`, to write.
    #[inline]
    fn page_mut(&mut self, block: u32, number: i64) -> &mut Page {
        let key = (block, number);
        let place = match self.place(key) {
            Some(Ok(place)) => place,
            shared => {
                let page = shared
                    .and_then(Result::err)
                    .map(|place| &*self.shared.pages[place as usize]);
                let place = self.own.add(key, page);
                self.recent[recent_slot(key)] = Some(Recent {
                    key,
                    place: Ok(place),
                });
                place
            }
        };
        &mut self.own.pages[place as usize]
    }

    /// What `size` bytes at `offset` of `block` hold; `None` where only [`Pages::read`] tells.
    #[inline]
    fn find(&mut self, block: u32, offset: i64, size: u32) -> Option<Found<'_>> {
        let (number, at) = place_of(offset);
        if at + size as usize > PAGE_BYTES {
            return None;
        }
        let page = match self.place((block, number))? {
            Ok(place) => &self.own.pages[place as usize],
            Err(place) => &self.shared.pages[place as usize],
        };
        page.find(at, size)
    }

    /// Forgets the machine's own pages `numbers` of `block`.
    fn remove(&mut self, block: u32, numbers: std::ops::RangeInclusive<i64>) {
        for number in numbers {
            self.own.remove(&(block, number));
        }
        self.forget(block);
    }

    /// No page of `block` is one used lately.
    fn forget(&mut self, block: u32) {
        for recent in &mut self.recent {
            if recent.is_some_and(|recent| recent.key.0 == block) {
                *recent = None;
            }
        }
    }

    #[inline]
    fn read(&self, block: u32, offset: i64, size: u32) -> Result<Value, MachineError> {
        let (number, at) = place_of(offset);
        if at + size as usize <= PAGE_BYTES {
            return self
                .page(block, number)
                .map_or(Ok(Value::Bits(0)), |page| page.read(at, size));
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
            let (number, place) = place_of(at);
            if let Some(page) = self.page(block, number) {
                let held = page.range(place as i64, count)?.into_iter();
                values.extend(held.map(|(from, held, value)| (at - offset + from, held, value)));
            }
        }
        Ok(values)
    }

    #[inline]
    fn write(
        &mut self,
        block: u32,
        offset: i64,
        size: u32,
        value: Value,
    ) -> Result<(), MachineError> {
        if size == 0 || size > VECTOR {
            return Err(MachineError::Size(size));
        }
        let (number, at) = place_of(offset);
        if at + size as usize <= PAGE_BYTES {
            if let Some([low, high]) = halves_of(size, value)? {
                let page = self.page_mut(block, number);
                page.write(at, QWORD, low);
                page.write(at + QWORD_BYTES, QWORD, high);
            } else {
                self.page_mut(block, number).write(at, size, value);
            }
            return Ok(());
        }
        for (at, count) in cuts(offset, size) {
            let part = value.part(at - offset, count)?;
            self.write(block, at, count, part)?;
        }
        Ok(())
    }

    /// The pages that differ from the shared ones.
    fn changed(&self) -> Vec<ChangedPage> {
        self.own
            .iter()
            .filter(|(key, page)| self.shared.get(key) != Some(&***page))
            .map(|(key, page)| ChangedPage {
                at: *key,
                page: page.clone(),
            })
            .collect()
    }

    /// Puts the changed pages `pages` on this fresh clone.
    fn apply(&mut self, pages: Vec<ChangedPage>) {
        self.recent = [None; RECENT];
        self.own = PageSet::default();
        for held in pages {
            self.own.add(held.at, Some(&held.page));
        }
    }

    /// Shares the machine's own pages, and the shared ones that `keeps` takes.
    fn share(&mut self, keeps: impl Fn(&PageKey) -> bool) {
        let mut all = PageSet::default();
        for (key, page) in self.shared.iter() {
            if keeps(key) && !self.own.places.contains_key(key) {
                all.add(*key, Some(page));
            }
        }
        for (key, page) in self.own.iter() {
            all.add(*key, Some(page));
        }
        *self = Self {
            shared: Arc::new(all),
            ..Self::default()
        };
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
            self.pages.forget(number);
            return self.freed.insert(number);
        }
        let Some(end) = self.ends.remove(&number) else {
            return false;
        };
        self.pages.remove(number, 0..=end.div_euclid(PAGE));
        true
    }

    /// What `size` bytes at `offset` of allocation `number` hold; `None` where only
    /// [`Heap::read`] tells.
    #[inline]
    pub fn find(&mut self, number: u32, offset: i64, size: u32) -> Option<Found<'_>> {
        // No page of an allocation that was freed is among the ones used lately.
        let key = (number, place_of(offset).0);
        if self.pages.recent(key).is_none() && !self.holds(number) {
            return None;
        }
        self.pages.find(number, offset, size)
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
        self.pages.apply(changes.pages);
        self.freed.extend(changes.freed);
        self.ends = changes.ends.into_iter().collect();
        true
    }

    /// Shares every allocation with the clones made from here on.
    pub fn share(&mut self) {
        self.pages.share(|(number, _)| !self.freed.contains(number));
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
    #[inline]
    pub fn missing(&self, offset: i64, size: u32) -> Vec<(i64, i64)> {
        let (number, at) = place_of(offset);
        if at + size as usize <= PAGE_BYTES && self.0.page(PROGRAM, number).is_some() {
            return Vec::new();
        }
        cuts(offset, size)
            .map(|(at, _)| place_of(at).0)
            .filter(|number| self.0.page(PROGRAM, *number).is_none())
            .map(|number| (number * PAGE, (number + 1) * PAGE))
            .collect()
    }

    /// What `size` bytes at `offset` hold; `None` where only [`ProgramPages::read`] tells.
    #[inline]
    pub fn find(&mut self, offset: i64, size: u32) -> Option<Found<'_>> {
        self.0.find(PROGRAM, offset, size)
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

    /// Puts the program's own `bytes` in the page of `offset`: none only makes the page.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Size`] for bytes past the end of the page.
    pub fn load(&mut self, offset: i64, bytes: &[u8]) -> Result<(), MachineError> {
        let (number, at) = place_of(offset);
        self.0
            .page_mut(PROGRAM, number)
            .bytes
            .get_mut(at..at + bytes.len())
            .ok_or(MachineError::Size(bytes.len() as u32))?
            .copy_from_slice(bytes);
        Ok(())
    }

    /// The pages that differ from those of the machine it was cloned from.
    pub fn changes(&self) -> Vec<ChangedPage> {
        self.0.changed()
    }

    /// Puts the changed pages `pages` on this fresh clone.
    pub fn apply(&mut self, pages: Vec<ChangedPage>) {
        self.0.apply(pages);
    }

    /// Shares every page with the clones made from here on.
    pub fn share(&mut self) {
        self.0.share(|_| true);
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

    /// The last span that starts at `offset` or before.
    #[must_use]
    pub fn span_of(&self, offset: i64) -> Option<(i64, i64)> {
        let after = self.spans.partition_point(|(start, _)| *start <= offset);
        Some(self.spans[after.checked_sub(1)?])
    }

    /// Whether every one of `size` bytes from `offset` is in a span.
    #[must_use]
    pub fn holds(&self, offset: i64, size: u32) -> bool {
        self.span_of(offset)
            .is_some_and(|(_, end)| end >= offset + i64::from(size))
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
        assert!(clone.pages.own.places.is_empty() && read(&clone, gone).is_none());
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
        assert_eq!(clone.pages.own.places.len(), 1);
    }

    /// What one clone holds past the template goes on to a fresh clone whole: its writes over a
    /// page end and before a block, its new blocks and its freed ones. No other clone sees it.
    #[test]
    fn the_changes_of_a_clone_go_to_a_fresh_one_only() {
        const OLD: Value = Value::Bits(1);
        const NEW: Value = Value::Bits(0x1122_3344_5566_7788);
        let mut template = Heap::default();
        let (kept, freed) = (template.allocate(), template.allocate());
        template.write(kept, 0, QWORD, OLD).unwrap().unwrap();
        template.share();
        let (mut player, other) = (template.clone(), template.clone());
        player.write(kept, PAGE - 4, QWORD, NEW).unwrap().unwrap();
        player.write(kept, -4, QWORD, NEW).unwrap().unwrap();
        let own = player.allocate();
        player.write(own, 8, QWORD, address()).unwrap().unwrap();
        assert!(player.free(freed));

        let mut next = template.clone();
        assert!(next.apply(player.changes(&template)));
        for heap in [&player, &next] {
            let read = |number, offset| heap.read(number, offset, QWORD).map(Result::unwrap);
            assert_eq!(read(kept, PAGE - 4), Some(NEW));
            assert_eq!(read(kept, -4), Some(NEW));
            assert_eq!(read(kept, 0), Some(Value::Bits(0x1122_3344)));
            assert_eq!(read(own, 8), Some(address()));
            assert_eq!(read(freed, 0), None);
        }
        assert_eq!(next.allocate(), player.allocate());
        for heap in [&template, &other] {
            let read = |number, offset| heap.read(number, offset, QWORD).map(Result::unwrap);
            assert_eq!(read(kept, 0), Some(OLD));
            assert_eq!(read(kept, PAGE - 4), Some(Value::Bits(0)));
            assert_eq!(read(freed, 0), Some(Value::Bits(0)));
            assert_eq!(read(own, 8), None);
        }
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
        let mut program = ProgramPages::default();
        program.load(0x10, &[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(program.read(0x11, 2).unwrap(), Value::Bits(0x0302));
        assert_eq!(program.read(0x13, 2).unwrap(), Value::Bits(0x0504));
        assert_eq!(program.read(PAGE - 2, 2).unwrap(), Value::Bits(0));
        assert!(program.load(PAGE - 2, &[1, 2, 3]).is_err());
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
            vec![(0, 6, Value::Bits(0x4433)), (6, 8, address())]
        );
        assert!(memory.range(10, 4).is_err());
    }

    /// The list of pieces the memory is to act as: each write in its order, the newest last.
    #[derive(Default)]
    struct Written(Vec<Piece>);

    impl Written {
        fn write(&mut self, start: i64, size: u32, value: Value) {
            if let Some([low, high]) = halves_of(size, value).unwrap() {
                self.write(start, QWORD, low);
                return self.write(start + i64::from(QWORD), QWORD, high);
            }
            let end = start + i64::from(size);
            self.0.retain(|piece| {
                matches!(piece.value, Value::Bits(_)) || !piece.is_over(start, end)
            });
            if !matches!(value, Value::Bits(_)) {
                // Its bytes are gone, also when a later write covers it in part.
                self.0.push(Piece {
                    start,
                    size,
                    value: Value::Bits(0),
                });
            }
            self.0.push(Piece { start, size, value });
        }
    }

    impl Held for Written {
        fn first_value(&self, from: i64, to: i64) -> Option<Piece> {
            self.0
                .iter()
                .filter(|piece| !matches!(piece.value, Value::Bits(_)) && piece.is_over(from, to))
                .min_by_key(|piece| piece.start)
                .copied()
        }

        fn bits(&self, from: i64, size: u32) -> u128 {
            (0..size).fold(0, |bits, number| {
                let at = from + i64::from(number);
                let byte = self
                    .0
                    .iter()
                    .rev()
                    .find(|piece| piece.is_over(at, at + 1))
                    .map_or(0, |piece| match piece.value {
                        Value::Bits(held) => held >> ((at - piece.start) * 8) & 0xff,
                        _ => 0,
                    });
                bits | byte << (number * BITS_PER_BYTE)
            })
        }
    }

    /// Writes of every size and kind at mixed places over two page ends read back as a plain
    /// list of the writes does, and so do the ranges and the memory after its way to the next
    /// sim.
    #[test]
    fn pages_act_as_the_list_of_the_writes() {
        const WRITES: u64 = 4_000;
        const SPAN: u64 = 0x60;
        const FACTOR: u64 = 0x9e37_79b9_7f4a_7c15;
        const SIZES: [u32; 7] = [1, 2, 3, 4, 8, 8, 16];
        let on_heap = |offset| Address {
            region: Region::Heap(7),
            offset,
        };
        let mut random = 1_u64;
        let mut next = |below: u64| {
            random = random.wrapping_mul(FACTOR).wrapping_add(FACTOR);
            (random >> 33) % below
        };
        for base in [-0x30, PAGE - 0x30, 0x40] {
            let (mut pieces, mut written) = (Pieces::default(), Written::default());
            for number in 0..WRITES {
                let at = base + next(SPAN) as i64;
                let size = SIZES[next(SIZES.len() as u64) as usize];
                let value = match (next(6), size) {
                    (0, 8 | 16) => Value::Address(on_heap(number as i64)),
                    (1, 8 | 16) => Value::Kept,
                    (2, 16) => Value::Flags(crate::slayer_script::Flags::default()),
                    (3, 1..8) => Value::LowAddress(on_heap(number as i64)),
                    (4, 8) => Value::Negated(on_heap(number as i64)),
                    _ => Value::Bits(u128::from(number + 1).wrapping_mul(u128::MAX / 251)),
                };
                pieces.write(at, size, value).unwrap();
                written.write(at, size, value);
                let (from, count) = (base + next(SPAN) as i64, 1 + next(16) as u32);
                assert_eq!(
                    pieces.read(from, count),
                    written.read_values(from, count),
                    "{count} bytes at {from:#x} after write {number}"
                );
                let length = 1 + next(SPAN) as u32;
                assert_eq!(pieces.range(from, length), written.range(from, length));
            }
            let bytes = postcard::to_allocvec(&pieces).unwrap();
            assert_eq!(postcard::from_bytes::<Pieces>(&bytes).unwrap(), pieces);
        }
    }

    /// An address in the last bytes of a page goes to the next sim with it.
    #[test]
    fn a_page_goes_on_whole() {
        let mut memory = Pieces::default();
        memory.write(PAGE - 8, QWORD, address()).unwrap();
        memory.write(0, 4, Value::Bits(5)).unwrap();
        let bytes = postcard::to_allocvec(&memory).unwrap();
        assert_eq!(postcard::from_bytes::<Pieces>(&bytes).unwrap(), memory);
    }

    /// A stack on the pages of a function that returned holds none of its values.
    #[test]
    fn a_spare_page_is_empty() {
        let mut spare = SparePages::default();
        let mut stack = Pieces::default();
        spare.write(&mut stack, -8, QWORD, address()).unwrap();
        spare.write(&mut stack, -12, 4, Value::Bits(5)).unwrap();
        spare.take(stack);
        let mut next = Pieces::default();
        spare.write(&mut next, 0, 4, Value::Bits(1)).unwrap();
        assert!(spare.0.is_empty());
        assert_eq!(next.read(0x1f4, 4).unwrap(), Value::Bits(0));
        assert_eq!(next.read(0x1f8, 8).unwrap(), Value::Bits(0));
    }
}
