// SPDX-License-Identifier: AGPL-3.0-or-later
//! The registers of the functions that run. Nearly all of them hold a small number or an address,
//! so a register is a tag and two words, not a whole [`Value`]; the few values that do not fit
//! lie in a list of their own.

use crate::slayer_script::value::{Address, QWORD, Region, VECTOR, Value, mask};

/// What a register holds; for an address, also its region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::slayer_script) struct Tag(u64);

impl Tag {
    /// Nothing set it.
    pub(in crate::slayer_script) const EMPTY: Self = Self(0);
    /// Bits that fit in the low word.
    pub(in crate::slayer_script) const SMALL: Self = Self(1);
    /// Bits that take both words.
    const VECTOR: Self = Self(2);
    const KEPT: Self = Self(3);
    const UNSET: Self = Self(4);
    /// Another value; the low word is its number in [`Registers::wide`].
    const WIDE: Self = Self(5);
    /// Another value of the constants of a function; the low word is its number there.
    const WIDE_CONSTANT: Self = Self(6);
    /// The tags of addresses, and all tags after them: the offset is the low word.
    const OBJECT: u64 = 8;
    const FRAME: u64 = 9;
    const HEAP: u64 = 10;
    const PROGRAM: u64 = 11;
    const TEXT: u64 = 12;
    const THREAD: u64 = 13;
    /// The bits below the number of the region.
    const KIND: u64 = 0xff;
    const NUMBER_SHIFT: u32 = 32;

    #[inline]
    const fn of_region(region: Region) -> Self {
        let (kind, number) = match region {
            Region::Object(number) => (Self::OBJECT, number),
            Region::Frame(number) => (Self::FRAME, number),
            Region::Heap(number) => (Self::HEAP, number),
            Region::Program => (Self::PROGRAM, 0),
            Region::Text(number) => (Self::TEXT, number),
            Region::Thread => (Self::THREAD, 0),
        };
        Self(kind | (number as u64) << Self::NUMBER_SHIFT)
    }

    /// Whether it is an address.
    #[inline]
    pub(in crate::slayer_script) const fn is_address(self) -> bool {
        self.0 & Self::KIND >= Self::OBJECT
    }

    #[inline]
    const fn region(self) -> Option<Region> {
        let number = (self.0 >> Self::NUMBER_SHIFT) as u32;
        Some(match self.0 & Self::KIND {
            Self::OBJECT => Region::Object(number),
            Self::FRAME => Region::Frame(number),
            Self::HEAP => Region::Heap(number),
            Self::PROGRAM => Region::Program,
            Self::TEXT => Region::Text(number),
            Self::THREAD => Region::Thread,
            _ => return None,
        })
    }
}

/// What a register holds. The high word is 0 for all but bits that take both words, so two equal
/// values that are not wide are equal cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::slayer_script) struct Cell {
    pub(in crate::slayer_script) tag: Tag,
    pub(in crate::slayer_script) low: u64,
    high: u64,
}

impl Cell {
    /// What a value that nothing set is to a reader that only passes it on.
    pub(in crate::slayer_script) const UNSET: Self = Self::tagged(Tag::UNSET, 0);
    /// What a register holds that nothing set. The quick ways of the machine give it for "not
    /// this way": a cell in the processor's registers costs a third of a `Result` in memory.
    pub(in crate::slayer_script) const EMPTY: Self = Self::tagged(Tag::EMPTY, 0);

    #[inline]
    const fn tagged(tag: Tag, low: u64) -> Self {
        Self { tag, low, high: 0 }
    }

    #[inline]
    pub(in crate::slayer_script) const fn small(bits: u64) -> Self {
        Self::tagged(Tag::SMALL, bits)
    }

    #[inline]
    pub(in crate::slayer_script) const fn of_bits(bits: u128) -> Self {
        let (low, high) = (bits as u64, (bits >> u64::BITS) as u64);
        let tag = if high == 0 { Tag::SMALL } else { Tag::VECTOR };
        Self { tag, low, high }
    }

    #[inline]
    pub(in crate::slayer_script) const fn of_address(address: Address) -> Self {
        Self::tagged(Tag::of_region(address.region), address.offset as u64)
    }

    /// The cell of a constant; one that does not fit goes to `wide`.
    pub(in crate::slayer_script) fn constant(value: Value, wide: &mut Vec<Value>) -> Self {
        Self::held(value).unwrap_or_else(|| {
            wide.push(value);
            Self::tagged(Tag::WIDE_CONSTANT, wide.len() as u64 - 1)
        })
    }

    /// The cell of `value`; `None` for one that does not fit.
    #[inline]
    fn held(value: Value) -> Option<Self> {
        Some(match value {
            Value::Bits(bits) => Self::of_bits(bits),
            Value::Address(address) => Self::of_address(address),
            Value::Kept => Self::tagged(Tag::KEPT, 0),
            Value::Unset => Self::UNSET,
            _ => return None,
        })
    }

    /// The bits; `None` for any other value.
    #[inline]
    pub(in crate::slayer_script) const fn bits(self) -> Option<u128> {
        if self.is_bits() {
            Some(self.low as u128 | (self.high as u128) << u64::BITS)
        } else {
            None
        }
    }

    /// The bits, when they fit in the low word.
    #[inline(always)]
    pub(in crate::slayer_script) fn word(self) -> Option<u64> {
        (self.tag == Tag::SMALL).then_some(self.low)
    }

    /// Whether it is a value of [`Registers::wide`] or of the constants of a function.
    #[inline(always)]
    pub(in crate::slayer_script) fn is_wide_constant(self) -> bool {
        self.tag == Tag::WIDE_CONSTANT
    }

    #[inline]
    pub(in crate::slayer_script) const fn is_bits(self) -> bool {
        self.tag.0 == Tag::SMALL.0 || self.tag.0 == Tag::VECTOR.0
    }

    #[inline]
    pub(in crate::slayer_script) fn is_empty(self) -> bool {
        self.tag == Tag::EMPTY
    }

    #[inline]
    pub(in crate::slayer_script) const fn address(self) -> Option<Address> {
        match self.tag.region() {
            Some(region) => Some(Address {
                region,
                offset: self.low as i64,
            }),
            None => None,
        }
    }

    /// The address, or the number, `offset` on, as [`Value::moved`] gives it; [`Cell::EMPTY`] for
    /// any other value.
    #[inline(always)]
    pub(in crate::slayer_script) const fn moved(self, offset: i64) -> Self {
        if self.tag.is_address() {
            self.stepped(offset)
        } else if self.is_bits() {
            Self::small(self.low.wrapping_add(offset as u64))
        } else {
            Self::EMPTY
        }
    }

    /// The address `by` bytes on.
    #[inline]
    pub(in crate::slayer_script) const fn stepped(self, by: i64) -> Self {
        Self::tagged(self.tag, self.low.wrapping_add(by as u64))
    }

    /// `size` bytes from byte `offset`, as [`Value::part`] gives them; [`Cell::EMPTY`] where only
    /// that tells.
    #[inline(always)]
    pub(in crate::slayer_script) const fn part(self, offset: i64, size: u32) -> Self {
        if self.tag.0 == Tag::SMALL.0 && offset >= 0 && offset < QWORD as i64 {
            let shifted = self.low >> (offset as u32 * u8::BITS);
            return Self::small(shifted & mask(size) as u64);
        }
        self.wide_part(offset, size)
    }

    /// [`Cell::part`] of what is not bits of the low word.
    const fn wide_part(self, offset: i64, size: u32) -> Self {
        if let Some(bits) = self.bits() {
            if offset < 0 || offset >= VECTOR as i64 {
                return Self::EMPTY;
            }
            return Self::of_bits(bits >> (offset as u32 * u8::BITS) & mask(size));
        }
        let whole = self.tag.is_address() || matches!(self.tag, Tag::KEPT | Tag::UNSET);
        if whole && offset == 0 && (size == QWORD || size == VECTOR) {
            self
        } else {
            Self::EMPTY
        }
    }

    /// The value; `constants` are the wide ones of the function that runs.
    #[inline]
    pub(in crate::slayer_script) fn value(
        self,
        registers: &Registers,
        constants: &[Value],
    ) -> Value {
        if let Some(bits) = self.bits() {
            return Value::Bits(bits);
        }
        if let Some(address) = self.address() {
            return Value::Address(address);
        }
        match self.tag {
            Tag::WIDE => registers.wide[self.low as usize],
            Tag::WIDE_CONSTANT => constants[self.low as usize],
            Tag::KEPT => Value::Kept,
            _ => Value::Unset,
        }
    }
}

/// Where the registers of a function start.
#[derive(Debug, Clone, Copy)]
pub(in crate::slayer_script) struct Start {
    pub(in crate::slayer_script) first: usize,
    wide: usize,
}

/// The registers of each function that runs, the newest last.
#[derive(Debug, Default)]
pub(in crate::slayer_script) struct Registers {
    tags: Vec<Tag>,
    /// The words of each register. They reach past the last tag: a tag says that its words count.
    lows: Vec<u64>,
    highs: Vec<u64>,
    /// The values that do not fit in two words. One is never changed, so registers share it.
    wide: Vec<Value>,
}

impl Clone for Registers {
    fn clone(&self) -> Self {
        let count = self.tags.len();
        Self {
            tags: self.tags.clone(),
            lows: self.lows[..count].to_vec(),
            highs: self.highs[..count].to_vec(),
            wide: self.wide.clone(),
        }
    }
}

impl Registers {
    /// Where the next function's registers start.
    #[inline]
    pub(in crate::slayer_script) const fn end(&self) -> Start {
        Start {
            first: self.tags.len(),
            wide: self.wide.len(),
        }
    }

    /// Adds `count` empty registers.
    #[inline]
    pub(in crate::slayer_script) fn add(&mut self, count: usize) {
        let end = self.tags.len() + count;
        self.tags.resize(end, Tag::EMPTY);
        if self.lows.len() < end {
            self.lows.resize(end, 0);
            self.highs.resize(end, 0);
        }
    }

    /// Drops the registers from `start` on.
    #[inline]
    pub(in crate::slayer_script) fn drop_from(&mut self, start: Start) {
        self.tags.truncate(start.first);
        self.wide.truncate(start.wide);
    }

    #[inline(always)]
    pub(in crate::slayer_script) fn get(&self, register: usize) -> Cell {
        let tag = self.tags[register];
        Cell {
            tag,
            low: self.lows[register],
            high: if tag == Tag::VECTOR {
                self.highs[register]
            } else {
                0
            },
        }
    }

    /// Sets a register to a cell of these registers.
    #[inline(always)]
    pub(in crate::slayer_script) fn set(&mut self, register: usize, cell: Cell) {
        self.tags[register] = cell.tag;
        self.lows[register] = cell.low;
        if cell.tag == Tag::VECTOR {
            self.highs[register] = cell.high;
        }
    }

    /// The cell of `value`, which lasts as long as the newest function's registers.
    #[inline]
    pub(in crate::slayer_script) fn cell_of(&mut self, value: Value) -> Cell {
        Cell::held(value).unwrap_or_else(|| {
            self.wide.push(value);
            Cell::tagged(Tag::WIDE, self.wide.len() as u64 - 1)
        })
    }

    /// `cell` as one of these registers; `constants` are the wide ones of the function that runs.
    #[inline]
    pub(in crate::slayer_script) fn own(&mut self, cell: Cell, constants: &[Value]) -> Cell {
        if cell.tag == Tag::WIDE_CONSTANT {
            self.cell_of(constants[cell.low as usize])
        } else {
            cell
        }
    }

    /// Drops the registers from `start` on, but not what `cells` hold.
    #[inline]
    pub(in crate::slayer_script) fn drop_but<const COUNT: usize>(
        &mut self,
        start: Start,
        cells: [Cell; COUNT],
    ) -> [Cell; COUNT] {
        if cells.iter().all(|cell| cell.tag != Tag::WIDE) {
            self.drop_from(start);
            return cells;
        }
        let values = cells.map(|cell| cell.value(self, &[]));
        self.drop_from(start);
        values.map(|value| self.cell_of(value))
    }

    /// The registers from `first` on.
    pub(in crate::slayer_script) fn from(&self, first: usize) -> Vec<Cell> {
        (first..self.tags.len())
            .map(|register| self.get(register))
            .collect()
    }

    /// Sets the registers from `first` on to `cells`.
    pub(in crate::slayer_script) fn put(&mut self, first: usize, cells: &[Cell]) {
        for (register, cell) in (first..).zip(cells) {
            self.set(register, *cell);
        }
    }

    /// Empties a register.
    #[inline]
    pub(in crate::slayer_script) fn clear(&mut self, register: usize) {
        self.set(register, Cell::EMPTY);
    }

    #[cfg(test)]
    pub(in crate::slayer_script) const fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.wide.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slayer_script::value::{Code, Flags};

    fn values() -> Vec<Value> {
        let regions = [
            Region::Object(9),
            Region::Frame(u32::MAX),
            Region::Heap(3),
            Region::Program,
            Region::Text(1),
            Region::Thread,
        ];
        let address = |region, offset| Address { region, offset };
        regions
            .into_iter()
            .flat_map(|region| [0, -8, i64::MAX].map(|at| Value::Address(address(region, at))))
            .chain([0, 7, u128::from(u64::MAX), 1 << 64, u128::MAX].map(Value::Bits))
            .chain([
                Value::Kept,
                Value::Unset,
                Value::Code(Code::Function(5)),
                Value::Flags(Flags::default()),
                Value::Difference(address(Region::Thread, 1), address(Region::Program, 2)),
            ])
            .collect()
    }

    #[test]
    fn a_register_gives_back_its_value() {
        let mut registers = Registers::default();
        let values = values();
        registers.add(values.len());
        for (number, value) in values.iter().enumerate() {
            let cell = registers.cell_of(*value);
            registers.set(number, cell);
        }
        let mut wide = Vec::new();
        for (number, value) in values.iter().enumerate() {
            let constant = Cell::constant(*value, &mut wide);
            assert_eq!(registers.get(number).value(&registers, &[]), *value);
            assert_eq!(constant.value(&registers, &wide), *value);
            let own = registers.own(constant, &wide);
            assert_eq!(own.value(&registers, &[]), *value);
        }
    }

    #[test]
    fn a_cell_moves_as_its_value_does() {
        let mut registers = Registers::default();
        for (value, by) in values()
            .into_iter()
            .flat_map(|value| [0, 1, -9, i64::MIN].map(|by| (value, by)))
        {
            let cell = registers.cell_of(value);
            let moved = Some(cell.moved(by))
                .filter(|moved| !moved.is_empty())
                .map(|cell| cell.value(&registers, &[]));
            assert_eq!(moved, value.moved(by).ok(), "{value:?} by {by}");
        }
    }

    #[test]
    fn a_part_of_a_cell_is_the_part_of_its_value() {
        let mut registers = Registers::default();
        for value in values() {
            let cell = registers.cell_of(value);
            for (offset, size) in [-1, 0, 1, 4, 8, 15, 16]
                .into_iter()
                .flat_map(|offset| [1, 2, 4, 8, 16].map(|size| (offset, size)))
            {
                let part = cell.part(offset, size);
                if !part.is_empty() {
                    let part = part.value(&registers, &[]);
                    assert_eq!(Ok(part), value.part(offset, size), "{value:?}");
                }
            }
        }
    }

    /// The results of a function outlive its registers, and a register that was used before is
    /// empty for the next function.
    #[test]
    fn results_outlive_their_function() {
        let mut registers = Registers::default();
        registers.add(1);
        let start = registers.end();
        registers.add(2);
        let code = Value::Code(Code::Function(5));
        let held = registers.cell_of(code);
        registers.set(start.first, held);
        let bits = Cell::of_bits(u128::MAX);
        registers.set(start.first + 1, bits);
        let [code_cell, bits_cell] = registers.drop_but(start, [held, bits]);
        assert_eq!(code_cell.value(&registers, &[]), code);
        assert_eq!(bits_cell.value(&registers, &[]), Value::Bits(u128::MAX));
        registers.add(2);
        assert!(registers.get(start.first).is_empty());
        assert!(registers.get(start.first + 1).is_empty());
    }
}
