// SPDX-License-Identifier: AGPL-3.0-or-later
//! The values the script's functions compute, the flags, and the instructions of
//! [`nw_content::player_script::Node::Op`].

use std::cmp::Ordering;

use nw_content::player_script::{Condition, FlagKind, TextId};
use serde::{Deserialize, Serialize};

use super::MachineError;
use super::library::Library;

/// An object of the host (the script template, the script data, the context, ...).
pub type ObjectId = u32;

/// The widest value: a vector register.
pub const VECTOR: u32 = 16;
const BITS_PER_BYTE: u32 = 8;
const FLOAT_LANES: usize = 4;
const FLOAT_BYTES: u32 = 4;
const SIGN_BIT_32: u32 = 31;
/// The low mantissa bits of a value that the rough root and the rough reciprocal do not read.
const ROOT_CELL_BITS: u32 = 13;
const RECIPROCAL_CELL_BITS: u32 = 12;
/// The mantissa bits of an `f64` after the 13 digits of a rough answer.
const ROUGH_DROPPED_BITS: u32 = 40;

/// Where an address points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Region {
    /// An object of the host.
    Object(ObjectId),
    /// The stack of a running function (its offsets are from the stack pointer at its entry).
    Frame(u32),
    /// Memory a built-in allocated.
    Heap(u32),
    /// The program's own data (offsets are program addresses).
    Program,
    /// A C string of the table's text list.
    Text(TextId),
    /// The thread's block of thread-local data.
    Thread,
}

/// An address: a region and an offset in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Address {
    /// The region.
    pub region: Region,
    /// The offset.
    pub offset: i64,
}

impl Address {
    /// The address `by` bytes on.
    #[must_use]
    pub const fn at(self, by: i64) -> Self {
        Self {
            region: self.region,
            offset: self.offset.wrapping_add(by),
        }
    }
}

/// Code the script can call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Code {
    /// A function of the program, by address.
    Function(u64),
    /// An imported function, by its text (`dll!function`).
    Import(TextId),
    /// A function of the machine's library that has no address of the program (an entry of
    /// the table of an object the library made).
    Library(Library),
}

/// The flags an instruction left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Flags {
    /// The result is 0 (or the compared values are equal).
    pub zero: bool,
    /// The result's top bit.
    pub sign: bool,
    /// The carry (an unsigned borrow, a float less, a tested bit).
    pub carry: bool,
    /// A signed overflow.
    pub overflow: bool,
    /// An even count of set bits in the result's low byte (or an unordered float compare).
    pub parity: bool,
    /// The flags of a compare of two values that have no order (code, or an address and a
    /// number): only equal and not equal hold or fail.
    pub equality_only: bool,
}

impl Flags {
    /// Whether `condition` holds.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::Unordered`] for a condition other than equal or not equal of
    /// [`Flags::equality_only`] flags.
    pub fn holds(self, condition: Condition) -> Result<bool, MachineError> {
        if self.equality_only && !matches!(condition, Condition::E | Condition::Ne) {
            return Err(MachineError::Unordered(condition));
        }
        Ok(match condition {
            Condition::E => self.zero,
            Condition::Ne => !self.zero,
            Condition::B => self.carry,
            Condition::Ae => !self.carry,
            Condition::Be => self.carry || self.zero,
            Condition::A => !self.carry && !self.zero,
            Condition::L => self.sign != self.overflow,
            Condition::Ge => self.sign == self.overflow,
            Condition::Le => self.zero || self.sign != self.overflow,
            Condition::G => !self.zero && self.sign == self.overflow,
            Condition::S => self.sign,
            Condition::Ns => !self.sign,
            Condition::P => self.parity,
            Condition::Np => !self.parity,
        })
    }

    /// The zero, sign and parity flags of `result` of `size` bytes; no carry, no overflow.
    #[must_use]
    pub fn of_result(result: u128, size: u32) -> Self {
        let result = result & mask(size);
        Self {
            zero: result == 0,
            sign: top_bit(result, size),
            parity: (result & 0xff).count_ones().is_multiple_of(2),
            ..Self::default()
        }
    }

    /// The flags of a float compare (`comiss`, `comisd`): equal, below, or unordered (a NaN
    /// sets all three).
    fn of_float_compare<F: PartialOrd + Copy>(first: F, second: F) -> Self {
        let unordered = first.partial_cmp(&second).is_none();
        Self {
            zero: unordered || first == second,
            carry: unordered || first < second,
            parity: unordered,
            ..Self::default()
        }
    }

    /// The flags of a result that may be an address ([`Flags::of_result`] for bits): an
    /// address is never 0 and lies in the low half, so its negative is negative.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] for a result that is neither bits nor an address.
    pub fn of_value(result: Value, size: u32) -> Result<Self, MachineError> {
        match result.low_bytes(size)? {
            Value::Address(_) | Value::Code(_) => Ok(Self::default()),
            // The negative of an address: not 0, and negative.
            Value::Negated(_) => Ok(Self {
                sign: true,
                ..Self::default()
            }),
            other => Ok(Self::of_result(other.bits()?, size)),
        }
    }
}

/// A value: bits, an address, code, flags, or a value the function only keeps for its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Value {
    /// Up to 128 bits (an integer, float bits, or a vector).
    Bits(u128),
    /// An address.
    Address(Address),
    /// Code.
    Code(Code),
    /// Flags.
    Flags(Flags),
    /// The caller's value of a register the function keeps (it only stores and restores it).
    Kept,
    /// An argument register the caller never set, or a part of an address a path variable
    /// holds: the code may pass it on or keep it, any other use fails.
    Unset,
    /// A vector whose four 32-bit lanes are not all bits: two pointers that one load, or a
    /// `punpcklqdq`, put together, or a pointer whose halves a `shufps` moves.
    Lanes(Lanes),
    /// The negative of an address: a number less an address (`mov r14d, 8; sub r14, rdi`),
    /// that an add of an address of its region turns into a number again.
    Negated(Address),
    /// The first address less the second, of two regions (`lea rdx, [rsp + 0x20]; sub rdx,
    /// rax`): an address of the second's region plus it is an address of the first's.
    Difference(Address, Address),
    /// The exclusive or of two heap addresses: an ordered tree gives a node the parent of
    /// another one with it and keeps the node's mark (`a ^ ((a ^ b) & !1)`).
    Mixed(Address, Address),
    /// The same with only the low bytes of the first, stretched to eight by their sign (the
    /// tree's `FUN_1407a9f90`, which keeps nothing of them but the mark).
    LowMixed(Address, Address),
    /// The low bytes of a heap address, fewer than eight: only its marks ([`POINTER_MARKS`])
    /// are known.
    LowAddress(Address),
}

/// The bits of a heap address that are 0 before code marks it: every allocation is aligned to
/// eight bytes at least. An ordered tree keeps the colour of a node in the lowest one of its
/// parent pointer.
const POINTER_MARKS: i64 = 7;

/// The number a mark mask of `bits` is, when it touches the marks of a pointer only.
fn marks_of(bits: u128) -> Option<i64> {
    i64::try_from(bits)
        .ok()
        .filter(|bits| *bits <= POINTER_MARKS)
}

/// The lanes of a [`Value::Lanes`]: each is bits or a half of one of at most two qword values
/// that hold no bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Lanes {
    wholes: [Whole; WHOLES],
    lanes: [Lane; FLOAT_LANES],
}

/// The most qword values that hold no bits a [`Value::Lanes`] holds halves of.
const WHOLES: usize = 2;

/// A 32-bit lane of a [`Value::Lanes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Lane {
    /// 32 bits.
    Bits(u32),
    /// The low half of a whole, by its number.
    Low(u8),
    /// The high half of a whole, by its number.
    High(u8),
}

/// A qword value that holds no bits, whose halves the lanes of a vector hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Whole {
    /// An address.
    Address(Address),
    /// Code.
    Code(Code),
    /// A kept value.
    Kept,
    /// An unset value.
    Unset,
}

impl Whole {
    const fn of(value: Value) -> Option<Self> {
        match value {
            Value::Address(address) => Some(Self::Address(address)),
            Value::Code(code) => Some(Self::Code(code)),
            Value::Kept => Some(Self::Kept),
            Value::Unset => Some(Self::Unset),
            _ => None,
        }
    }

    const fn value(self) -> Value {
        match self {
            Self::Address(address) => Value::Address(address),
            Self::Code(code) => Value::Code(code),
            Self::Kept => Value::Kept,
            Self::Unset => Value::Unset,
        }
    }
}

/// A lane with its whole: what the machine computes lanes as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaneOf {
    Bits(u32),
    Low(Whole),
    High(Whole),
}

const NO_LANES: [LaneOf; FLOAT_LANES] = [LaneOf::Bits(0); FLOAT_LANES];

impl Value {
    /// The bits of the value.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] for an address, code, flags, a kept or an unset value.
    pub fn bits(self) -> Result<u128, MachineError> {
        match self {
            Self::Bits(bits) => Ok(bits),
            other => Err(MachineError::NotBits(other)),
        }
    }

    /// The address the value holds.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotAddress`] for any other value.
    pub fn address(self) -> Result<Address, MachineError> {
        match self {
            Self::Address(address) => Ok(address),
            other => Err(MachineError::NotAddress(other)),
        }
    }

    /// The memory the value points at. A number is an address of the program: the program's
    /// data holds its pointers as numbers (the file's absolute addresses, at its preferred base).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotAddress`] for a value that is neither an address nor a number.
    pub fn memory(self) -> Result<Address, MachineError> {
        match self {
            Self::Bits(address) => Ok(Address {
                region: Region::Program,
                offset: i64::try_from(address).map_err(|_| MachineError::NotAddress(self))?,
            }),
            other => other.address(),
        }
    }

    /// The address, or the number, `offset` on.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotAddress`] for any other value.
    #[inline]
    pub(super) fn moved(&self, offset: i64) -> Result<Self, MachineError> {
        match *self {
            Self::Address(address) => Ok(Self::Address(address.at(offset))),
            Self::Bits(bits) => Ok(Self::Bits(bits.wrapping_add(offset as u128) & mask(QWORD))),
            other => Err(MachineError::NotAddress(other)),
        }
    }

    /// The low float of the value.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] when the value holds no bits.
    pub fn float(self) -> Result<f32, MachineError> {
        Ok(lane(self.bits()?, 0))
    }

    /// The low double of the value.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] when the value holds no bits.
    pub fn double(self) -> Result<f64, MachineError> {
        Ok(f64::from_bits(self.bits()? as u64))
    }

    /// A float as a value.
    #[must_use]
    pub fn of_float(value: f32) -> Self {
        Self::Bits(u128::from(value.to_bits()))
    }

    /// `size` bytes of the value from byte `offset`. An address in a vector register has its
    /// upper half 0 (`movq`): its first eight bytes and the vector's sixteen are the address.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] for bytes of an address other than all eight.
    pub fn part(self, offset: i64, size: u32) -> Result<Self, MachineError> {
        let end = offset + i64::from(size);
        match self {
            Self::Bits(bits) => part_of_bits(bits, offset, size),
            whole @ (Self::Address(_)
            | Self::Code(_)
            | Self::Kept
            | Self::Unset
            | Self::Negated(_)
            | Self::Difference(..))
                if offset == 0 && (size == QWORD || size == VECTOR) =>
            {
                Ok(whole)
            }
            Self::Address(address) | Self::LowAddress(address)
                if offset == 0
                    && size < QWORD
                    && size > 0
                    && matches!(address.region, Region::Heap(_)) =>
            {
                Ok(Self::LowAddress(address))
            }
            Self::Lanes(_) if offset >= 0 && end <= i64::from(VECTOR) && size > 0 => {
                let lanes = self.vector_lanes()?;
                let lane = i64::from(FLOAT_BYTES);
                let covered = &lanes[(offset / lane) as usize..=((end - 1) / lane) as usize];
                if covered.iter().all(|lane| matches!(lane, LaneOf::Bits(_))) {
                    let bits = lanes.map(|lane| match lane {
                        LaneOf::Bits(bits) => bits,
                        LaneOf::Low(_) | LaneOf::High(_) => 0,
                    });
                    return Self::Bits(of_integer_lanes(bits)).part(offset, size);
                }
                let mut picked = NO_LANES;
                picked[..covered.len()].copy_from_slice(covered);
                match Self::of_vector_lanes(picked)? {
                    whole
                        if offset.rem_euclid(lane) == 0
                            && (size == VECTOR || !matches!(whole, Self::Lanes(_))) =>
                    {
                        Ok(whole)
                    }
                    _ => Err(MachineError::PartOfAddress(self)),
                }
            }
            other => Err(MachineError::PartOfAddress(other)),
        }
    }

    /// The value an instruction of `size` bytes reads: the low `size` bytes of a vector of two
    /// halves, any other value as it is.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when those bytes cut a half that is no bits.
    pub fn low_bytes(self, size: u32) -> Result<Self, MachineError> {
        match self {
            Self::Lanes(_) => self.part(0, size),
            other => Ok(other),
        }
    }

    /// Qword half `number` (0 the low, 1 the high) of a vector.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] for a value with no such half.
    pub fn half(self, number: i64) -> Result<Self, MachineError> {
        match self {
            Self::Address(_) | Self::Code(_) | Self::Kept | Self::Unset if number == 1 => {
                Ok(Self::Bits(0))
            }
            _ => self.part(number * i64::from(QWORD), QWORD),
        }
    }

    /// The vector of the qword values `low` and `high`: bits when both are bits, and `low`
    /// itself when it is an address, code, a kept or an unset value and `high` is 0 (as such a
    /// value reads as a vector).
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when a half is no qword value.
    pub fn of_halves(low: Self, high: Self) -> Result<Self, MachineError> {
        let low = low.part(0, QWORD)?.vector_lanes()?;
        let high = high.part(0, QWORD)?.vector_lanes()?;
        Self::of_vector_lanes([low[0], low[1], high[0], high[1]])
    }

    /// The four 32-bit lanes of the value as a vector register holds it: an address, code, a
    /// kept or an unset value fills the low two and 0 the high two.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] for flags, a negated address or a difference.
    fn vector_lanes(self) -> Result<[LaneOf; FLOAT_LANES], MachineError> {
        if let Some(whole) = Whole::of(self) {
            return Ok([
                LaneOf::Low(whole),
                LaneOf::High(whole),
                LaneOf::Bits(0),
                LaneOf::Bits(0),
            ]);
        }
        match self {
            Self::Bits(bits) => Ok(integer_lanes(bits).map(LaneOf::Bits)),
            Self::Lanes(Lanes { wholes, lanes }) => Ok(lanes.map(|lane| match lane {
                Lane::Bits(bits) => LaneOf::Bits(bits),
                Lane::Low(number) => LaneOf::Low(wholes[usize::from(number)]),
                Lane::High(number) => LaneOf::High(wholes[usize::from(number)]),
            })),
            other => Err(MachineError::PartOfAddress(other)),
        }
    }

    /// The vector of `lanes`: bits when all are bits, and an address, code, a kept or an unset
    /// value when the low two lanes are its halves in order and the high two are 0.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] when the lanes hold halves of more than
    /// [`WHOLES`] values.
    fn of_vector_lanes(lanes: [LaneOf; FLOAT_LANES]) -> Result<Self, MachineError> {
        match lanes {
            [
                LaneOf::Bits(a),
                LaneOf::Bits(b),
                LaneOf::Bits(c),
                LaneOf::Bits(d),
            ] => return Ok(Self::Bits(of_integer_lanes([a, b, c, d]))),
            [
                LaneOf::Low(low),
                LaneOf::High(high),
                LaneOf::Bits(0),
                LaneOf::Bits(0),
            ] if low == high => return Ok(low.value()),
            _ => {}
        }
        let mut wholes: Vec<Whole> = Vec::with_capacity(WHOLES);
        let mut number_of = |whole: Whole| -> Result<u8, MachineError> {
            let number = wholes
                .iter()
                .position(|known| *known == whole)
                .unwrap_or_else(|| {
                    wholes.push(whole);
                    wholes.len() - 1
                });
            u8::try_from(number)
                .ok()
                .filter(|number| usize::from(*number) < WHOLES)
                .ok_or(MachineError::PartOfAddress(whole.value()))
        };
        let mut stored = [Lane::Bits(0); FLOAT_LANES];
        for (lane, of) in stored.iter_mut().zip(lanes) {
            *lane = match of {
                LaneOf::Bits(bits) => Lane::Bits(bits),
                LaneOf::Low(whole) => Lane::Low(number_of(whole)?),
                LaneOf::High(whole) => Lane::High(number_of(whole)?),
            };
        }
        let first = wholes[0];
        Ok(Self::Lanes(Lanes {
            wholes: [first, wholes.get(1).copied().unwrap_or(first)],
            lanes: stored,
        }))
    }

    /// `old` with its low `size` bytes from `new`, as a scalar move or operation on a vector
    /// register, or a byte or word write to a general register, leaves it: a write of whole
    /// lanes keeps the halves of a pointer in the other lanes, and a write of part of a lane
    /// to a register that held an address leaves no address.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] when a write of part of a lane writes no bits, and
    /// [`MachineError::PartOfAddress`] when a value holds no lanes.
    pub fn merged(old: Self, new: Self, size: u32) -> Result<Self, MachineError> {
        let old = if matches!(old, Self::Kept | Self::Unset) {
            Self::Bits(0)
        } else {
            old
        };
        if !size.is_multiple_of(FLOAT_BYTES)
            || size > VECTOR
            || matches!((old, new), (Self::Bits(_), Self::Bits(_)))
        {
            let old = if let Self::Bits(bits) = old { bits } else { 0 };
            return Ok(Self::Bits(old & !mask(size) | new.bits()? & mask(size)));
        }
        let mut lanes = old.vector_lanes()?;
        let count = (size / FLOAT_BYTES) as usize;
        lanes[..count].copy_from_slice(&new.vector_lanes()?[..count]);
        Self::of_vector_lanes(lanes)
    }
}

/// `size` bytes of `bits` from byte `offset`, as [`Value::part`] gives them.
#[inline]
fn part_of_bits(bits: u128, offset: i64, size: u32) -> Result<Value, MachineError> {
    let shift = u32::try_from(offset).map_err(|_| MachineError::Offset(offset))? * BITS_PER_BYTE;
    Ok(Value::Bits(
        bits.checked_shr(shift).unwrap_or(0) & mask(size),
    ))
}

/// The largest alignment a frame pointer is aligned to: the frame's base is a multiple of it.
const FRAME_ALIGNMENT: i64 = 64;
/// How far past a multiple of 16 the stack pointer is at a function's entry (the return
/// address the call pushed; the calling convention keeps the stack 16-aligned at a call).
const ENTRY_STACK_MISALIGNMENT: i64 = 8;

/// The alignment `mask` aligns down to, when it is the negative of a power of two of at most
/// [`FRAME_ALIGNMENT`].
fn alignment_of(mask: u128) -> Option<i64> {
    let alignment = (mask as u64).wrapping_neg();
    (alignment.is_power_of_two() && alignment <= FRAME_ALIGNMENT as u64).then_some(alignment as i64)
}

/// The size of an address.
pub const QWORD: u32 = 8;
/// The size of a dword.
pub const DWORD: u32 = 4;
/// The size of a word.
pub const WORD: u32 = 2;
/// The size of a byte.
pub const BYTE: u32 = 1;

/// The mask of `size` bytes.
#[must_use]
pub const fn mask(size: u32) -> u128 {
    if size >= VECTOR {
        u128::MAX
    } else {
        (1u128 << (size * BITS_PER_BYTE)) - 1
    }
}

fn top_bit(value: u128, size: u32) -> bool {
    let size = size.clamp(1, VECTOR);
    value >> (size * BITS_PER_BYTE - 1) & 1 == 1
}

/// `value` of `size` bytes, sign extended to 128 bits.
#[must_use]
pub fn signed(value: u128, size: u32) -> i128 {
    let size = size.clamp(1, VECTOR);
    let unused = (VECTOR - size) * BITS_PER_BYTE;
    ((value << unused) as i128) >> unused
}

fn lane(bits: u128, number: usize) -> f32 {
    let shift = u32::try_from(number).unwrap_or(0) * FLOAT_BYTES * BITS_PER_BYTE;
    f32::from_bits((bits >> shift) as u32)
}

fn lanes(bits: u128) -> [f32; FLOAT_LANES] {
    std::array::from_fn(|number| lane(bits, number))
}

fn of_lanes(values: [f32; FLOAT_LANES]) -> u128 {
    values.iter().enumerate().fold(0, |bits, (number, value)| {
        let shift = u32::try_from(number).unwrap_or(0) * FLOAT_BYTES * BITS_PER_BYTE;
        bits | u128::from(value.to_bits()) << shift
    })
}

/// The four 32-bit integers of a vector.
fn integer_lanes(bits: u128) -> [u32; FLOAT_LANES] {
    let lane_width = FLOAT_BYTES * BITS_PER_BYTE;
    std::array::from_fn(|number| (bits >> (number as u32 * lane_width)) as u32)
}

/// The vector of four 32-bit integers.
fn of_integer_lanes(values: [u32; FLOAT_LANES]) -> u128 {
    let lane_width = FLOAT_BYTES * BITS_PER_BYTE;
    (0..FLOAT_LANES).fold(0, |bits, number| {
        bits | u128::from(values[number]) << (number as u32 * lane_width)
    })
}

fn of_masks(values: [bool; FLOAT_LANES]) -> u128 {
    of_lanes(values.map(|on| f32::from_bits(if on { u32::MAX } else { 0 })))
}

/// `low` as the low float of `old`, the upper bytes kept.
fn with_low_float(old: u128, low: u32) -> u128 {
    old & !mask(FLOAT_BYTES) | u128::from(low)
}

/// The flags of an instruction of `kind` on `first` and `second` of `size` bytes.
///
/// # Errors
///
/// Returns [`MachineError::Compare`] when the two values cannot be compared (an address with a
/// number other than 0, or addresses of two regions).
pub fn flags_of(
    kind: FlagKind,
    first: Value,
    second: Value,
    size: u32,
) -> Result<Flags, MachineError> {
    let (first, second) = (first.low_bytes(size)?, second.low_bytes(size)?);
    match kind {
        FlagKind::Cmp => compare(first, second, size),
        FlagKind::Test => match (first, second) {
            (Value::Bits(first), Value::Bits(second)) => Ok(Flags::of_result(first & second, size)),
            (Value::Address(address) | Value::LowAddress(address), Value::Bits(bits))
            | (Value::Bits(bits), Value::Address(address) | Value::LowAddress(address))
                if matches!(address.region, Region::Heap(_))
                    && let Some(marks) = marks_of(bits) =>
            {
                Ok(Flags::of_result((address.offset & marks) as u128, size))
            }
            // An address is never 0 and lies in the low half.
            (Value::Address(_) | Value::Code(_), same) if same == first => Ok(Flags::default()),
            _ => Err(MachineError::Compare(Box::new((first, second)))),
        },
        FlagKind::Comiss | FlagKind::Ucomiss => {
            Ok(Flags::of_float_compare(first.float()?, second.float()?))
        }
        FlagKind::Comisd | FlagKind::Ucomisd => {
            Ok(Flags::of_float_compare(first.double()?, second.double()?))
        }
        FlagKind::Bit => {
            let bit = first_bits_bit(second.bits()?, size);
            Ok(Flags {
                carry: first.bits()? >> bit & 1 == 1,
                ..Flags::default()
            })
        }
    }
}

/// The mask of `size` bytes in a word.
#[inline]
pub(super) const fn word_mask(size: u32) -> u64 {
    mask(size) as u64
}

/// Whether `condition` holds of the flags of an instruction ([`flags_of`]) on two values that fit
/// in a word; of a float compare, on the low words of two values. `None` for a condition that takes
/// the flags themselves.
#[inline]
pub(super) fn holds_of_words(
    kind: FlagKind,
    condition: Condition,
    first: u64,
    second: u64,
    size: u32,
) -> Option<bool> {
    let covered = word_mask(size);
    let (a, b) = (first & covered, second & covered);
    let signed = |value: u64| {
        let unused = u64::BITS - size.clamp(1, QWORD) * BITS_PER_BYTE;
        (value << unused) as i64 >> unused
    };
    Some(match kind {
        FlagKind::Cmp => match condition {
            Condition::E => a == b,
            Condition::Ne => a != b,
            Condition::B => a < b,
            Condition::Ae => a >= b,
            Condition::Be => a <= b,
            Condition::A => a > b,
            _ if size > QWORD => return None,
            Condition::L => signed(a) < signed(b),
            Condition::Ge => signed(a) >= signed(b),
            Condition::Le => signed(a) <= signed(b),
            Condition::G => signed(a) > signed(b),
            _ => return None,
        },
        FlagKind::Test => match condition {
            Condition::E => a & b == 0,
            Condition::Ne => a & b != 0,
            _ if size > QWORD => return None,
            Condition::S | Condition::L => signed(a & b) < 0,
            Condition::Ns | Condition::Ge => signed(a & b) >= 0,
            Condition::Le => signed(a & b) <= 0,
            Condition::G => signed(a & b) > 0,
            _ => return None,
        },
        FlagKind::Comiss | FlagKind::Ucomiss => {
            let (a, b) = (f32::from_bits(first as u32), f32::from_bits(second as u32));
            match condition {
                Condition::A => a > b,
                Condition::Be => a.partial_cmp(&b).is_none_or(Ordering::is_le),
                Condition::Ae => a >= b,
                Condition::B => a.partial_cmp(&b).is_none_or(Ordering::is_lt),
                _ => return None,
            }
        }
        FlagKind::Bit if size <= QWORD => {
            let set = a >> first_bits_bit(b.into(), size) & 1 == 1;
            match condition {
                Condition::B => set,
                Condition::Ae => !set,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// The bit number a bit instruction on `size` bytes reads from `bit`.
fn first_bits_bit(bit: u128, size: u32) -> u32 {
    (bit as u32) % (size.clamp(1, VECTOR) * BITS_PER_BYTE)
}

fn compare(first: Value, second: Value, size: u32) -> Result<Flags, MachineError> {
    let (first_bits, second_bits) = match (first, second) {
        (Value::Bits(first), Value::Bits(second)) => (first, second),
        // An address against 0: above it, and positive.
        (Value::Address(_) | Value::Code(_), Value::Bits(0)) => return Ok(Flags::default()),
        (Value::Bits(0), Value::Address(_) | Value::Code(_)) => {
            return Ok(Flags {
                carry: true,
                sign: true,
                ..Flags::default()
            });
        }
        (Value::Address(first), Value::Address(second)) if first.region == second.region => {
            (first.offset as u64 as u128, second.offset as u64 as u128)
        }
        // Two regions share no address, so one lies whole below the other: here in the order of
        // [`Region`]. The program's strings ask it when they take new text (`FUN_1402b0720`'s
        // callers: does the text lie in the string's own memory?). An address of a program is
        // positive, so its signed order is the same.
        (Value::Address(first), Value::Address(second)) => {
            return Ok(Flags {
                carry: first < second,
                sign: first < second,
                ..Flags::default()
            });
        }
        // Code has no order.
        (Value::Code(_), Value::Code(_)) => {
            return Ok(Flags {
                zero: first == second,
                equality_only: true,
                ..Flags::default()
            });
        }
        // An address against a number other than 0 (a pointer step, `sub reg, 8`): never
        // equal, and no order.
        (Value::Address(_) | Value::Code(_), Value::Bits(_))
        | (Value::Bits(_), Value::Address(_) | Value::Code(_)) => {
            return Ok(Flags {
                equality_only: true,
                ..Flags::default()
            });
        }
        _ => return Err(MachineError::Compare(Box::new((first, second)))),
    };
    let (first, second) = (first_bits & mask(size), second_bits & mask(size));
    let result = first.wrapping_sub(second) & mask(size);
    let overflow = top_bit((first ^ second) & (first ^ result), size);
    Ok(Flags {
        carry: first < second,
        overflow,
        ..Flags::of_result(result, size)
    })
}

/// An instruction of [`nw_content::player_script::Node::Op`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    /// a + b.
    Add,
    /// a - b.
    Sub,
    /// a - b - carry (c: the carry predicate).
    SubtractBorrow,
    /// a | b.
    Or,
    /// a & b.
    And,
    /// a ^ b.
    Xor,
    /// a + 1.
    Increment,
    /// a - 1.
    Decrement,
    /// 0 - a.
    Negate,
    /// a << b.
    ShiftLeft,
    /// a >> b, unsigned.
    ShiftRight,
    /// a >> b, signed.
    ShiftRightSigned,
    /// a rotated left by b bits.
    RotateLeft,
    /// a rotated right by b bits.
    RotateRight,
    /// The low half of a * b (three inputs: b * c), signed.
    MultiplySigned,
    /// The high half of a * b, signed.
    MultiplySignedHigh,
    /// The low half of a * b, unsigned.
    Multiply,
    /// The high half of a * b, unsigned.
    MultiplyHigh,
    /// a sign extended from b bytes.
    SignExtend,
    /// a with bit b set.
    BitSet,
    /// a with bit b cleared.
    BitClear,
    /// a with its low float b's low float plus a's.
    AddScalar,
    /// The low float a - b.
    SubtractScalar,
    /// The low float a * b.
    MultiplyScalar,
    /// The low float a / b.
    DivideScalar,
    /// The low float min(a, b).
    MinimumScalar,
    /// The low float max(a, b).
    MaximumScalar,
    /// The low float sqrt(b).
    SquareRootScalar,
    /// The low float a <= b as a mask.
    LessEqualScalar,
    /// Four floats a + b.
    AddPacked,
    /// Four floats a - b.
    SubtractPacked,
    /// Four floats a * b.
    MultiplyPacked,
    /// Four floats a / b.
    DividePacked,
    /// Four floats a < b as masks.
    LessPacked,
    /// Four floats sqrt(a).
    SquareRootPacked,
    /// Four floats 1 / sqrt(a), as roughly as the processor gives them.
    ReciprocalSquareRootPacked,
    /// Four 32-bit integers of a as floats.
    IntegersToFloats,
    /// The sign bits of a's four floats.
    SignMask,
    /// a's low float, truncated to an integer.
    FloatToInteger,
    /// a with its low float the integer b of c bytes.
    IntegerToFloat,
    /// The low floats of a and b, interleaved.
    UnpackLow,
    /// Two floats of a, two of b, as the immediate c picks.
    Shuffle,
    /// a shifted right by b bytes.
    ShiftBytesRight,
    /// !a.
    Not,
    /// rdx of `cqo`: every bit the sign of a.
    SignFill,
    /// rax of `cdqe`: a's low half sign extended.
    SignExtendHalf,
    /// The quotient of the signed (c:a) / b.
    DivideSigned,
    /// The remainder of the signed (c:a) / b.
    DivideSignedRemainder,
    /// The quotient of the unsigned (c:a) / b.
    Divide,
    /// The remainder of the unsigned (c:a) / b.
    DivideRemainder,
    /// The number of a's lowest set bit.
    LowestBit,
    /// The number of a's highest set bit.
    HighestBit,
    /// Four floats 1 / a.
    ReciprocalPacked,
    /// Sixteen bytes a == b as byte masks.
    EqualBytes,
    /// The top bits of a's sixteen bytes.
    ByteSignMask,
    /// The low bytes of a and b, interleaved.
    UnpackLowBytes,
    /// The low 16-bit words of a and b, interleaved.
    UnpackLowWords,
    /// The low 64-bit halves of a and b.
    UnpackLowHalves,
    /// The high floats of a and b, interleaved.
    UnpackHigh,
    /// The high 64-bit halves of a and b.
    UnpackHighHalves,
    /// The low half of a, then the low half of b.
    MoveLowToHigh,
    /// The four 32-bit integers of a as the immediate b picks.
    ShuffleIntegers,
    /// Two 64-bit integers a + b.
    AddHalves,
    /// !a & b.
    AndNot,
    /// a with its low double a + b.
    AddDouble,
    /// a with its low double a * b.
    MultiplyDouble,
    /// a with its low double a / b.
    DivideDouble,
    /// a with its low double the integer b of c bytes.
    IntegerToDouble,
    /// The two low 32-bit integers of a as doubles.
    IntegersToDoubles,
    /// Sixteen signed bytes a > b as byte masks.
    GreaterBytes,
    /// Four 32-bit integers of a shifted left by b bits.
    ShiftLanesLeft,
    /// Four 32-bit integers of a shifted right by b bits.
    ShiftLanesRight,
    /// a shifted left by b bytes.
    ShiftBytesLeft,
    /// Four 32-bit integers a + b.
    AddLanes,
    /// Four 32-bit integers a * b, the low 32 bits of each.
    MultiplyLanes,
    /// The 32-bit integers 0 and 2 of a and b multiplied into two 64-bit integers.
    MultiplyEvenLanes,
    /// a with the 32-bit integer c of it set to b.
    InsertLane,
    /// The 32-bit integer b of a.
    ExtractLane,
    /// Two 64-bit integers of a shifted left by b bits.
    ShiftHalvesLeft,
    /// Two 64-bit integers of a shifted right by b bits.
    ShiftHalvesRight,
    /// The integer of the low double of a, truncated.
    DoubleToInteger,
    /// a with its low double a - b.
    SubtractDouble,
    /// a with its low double the smaller of a and b.
    MinimumDouble,
    /// a with its low double the low float of b.
    FloatToDouble,
    /// a with its low float the low double of b.
    DoubleToFloat,
    /// The two low floats of a as doubles.
    FloatsToDoubles,
    /// The two doubles of a as the two low floats, the upper bytes 0.
    DoublesToFloats,
    /// The sign bits of the two doubles of a.
    DoubleSignMask,
    /// a with its low float 1 / sqrt of the low float of b, as roughly as the processor gives it.
    ReciprocalSquareRootScalar,
    /// The smaller of each float of a and b.
    MinimumPacked,
    /// The larger of each float of a and b.
    MaximumPacked,
    /// Each float of a == b as masks.
    EqualPacked,
    /// Each float of a != b as masks (also when either is not a number).
    NotEqualPacked,
    /// Each float of a <= b as masks.
    LessEqualPacked,
    /// Each float of a not <= b as masks (also when either is not a number).
    NotLessEqualPacked,
    /// Each float of b where the float of c has its sign bit, else of a.
    Blend,
}

impl Instruction {
    /// The instruction of a mnemonic of the table.
    #[must_use]
    pub fn of_mnemonic(mnemonic: &str) -> Option<Self> {
        Some(match mnemonic {
            "add" => Self::Add,
            "sub" => Self::Sub,
            "sbb" => Self::SubtractBorrow,
            "or" | "orps" | "por" => Self::Or,
            "andnps" => Self::AndNot,
            "addsd" => Self::AddDouble,
            "mulsd" => Self::MultiplyDouble,
            "divsd" => Self::DivideDouble,
            "cvtsi2sd" => Self::IntegerToDouble,
            "cvtdq2pd" => Self::IntegersToDoubles,
            "pcmpgtb" => Self::GreaterBytes,
            "pslld" => Self::ShiftLanesLeft,
            "psrld" => Self::ShiftLanesRight,
            "pslldq" => Self::ShiftBytesLeft,
            "and" | "andps" | "pand" => Self::And,
            "xor" | "xorps" | "pxor" => Self::Xor,
            "inc" => Self::Increment,
            "dec" => Self::Decrement,
            "neg" => Self::Negate,
            "shl" => Self::ShiftLeft,
            "shr" => Self::ShiftRight,
            "sar" => Self::ShiftRightSigned,
            "rol" => Self::RotateLeft,
            "ror" => Self::RotateRight,
            "imul" => Self::MultiplySigned,
            "imul_high" => Self::MultiplySignedHigh,
            "mul" => Self::Multiply,
            "mul_high" => Self::MultiplyHigh,
            "movsx" => Self::SignExtend,
            "bts" => Self::BitSet,
            "btr" => Self::BitClear,
            "addss" => Self::AddScalar,
            "subss" => Self::SubtractScalar,
            "mulss" => Self::MultiplyScalar,
            "divss" => Self::DivideScalar,
            "minss" => Self::MinimumScalar,
            "maxss" => Self::MaximumScalar,
            "sqrtss" => Self::SquareRootScalar,
            "cmpless" => Self::LessEqualScalar,
            "addps" => Self::AddPacked,
            "subps" => Self::SubtractPacked,
            "mulps" => Self::MultiplyPacked,
            "divps" => Self::DividePacked,
            "cmpltps" => Self::LessPacked,
            "sqrtps" => Self::SquareRootPacked,
            "rsqrtps" => Self::ReciprocalSquareRootPacked,
            "cvtdq2ps" => Self::IntegersToFloats,
            "movmskps" => Self::SignMask,
            "cvttss2si" => Self::FloatToInteger,
            "cvtsi2ss" => Self::IntegerToFloat,
            "unpcklps" | "punpckldq" => Self::UnpackLow,
            "shufps" => Self::Shuffle,
            "psrldq" => Self::ShiftBytesRight,
            "not" => Self::Not,
            "cqo" | "cdq" => Self::SignFill,
            "cdqe" => Self::SignExtendHalf,
            "idiv" => Self::DivideSigned,
            "idiv_high" => Self::DivideSignedRemainder,
            "div" => Self::Divide,
            "div_high" => Self::DivideRemainder,
            "bsf" => Self::LowestBit,
            "bsr" => Self::HighestBit,
            "rcpps" => Self::ReciprocalPacked,
            "pcmpeqb" => Self::EqualBytes,
            "pmovmskb" => Self::ByteSignMask,
            "punpcklbw" => Self::UnpackLowBytes,
            "punpcklwd" => Self::UnpackLowWords,
            "punpcklqdq" | "unpcklpd" => Self::UnpackLowHalves,
            "unpckhps" => Self::UnpackHigh,
            "unpckhpd" => Self::UnpackHighHalves,
            "movlhps" => Self::MoveLowToHigh,
            "pshufd" => Self::ShuffleIntegers,
            "paddq" => Self::AddHalves,
            "paddd" => Self::AddLanes,
            "pmulld" => Self::MultiplyLanes,
            "pmuludq" => Self::MultiplyEvenLanes,
            "pinsrd" => Self::InsertLane,
            "pextrd" => Self::ExtractLane,
            "psllq" => Self::ShiftHalvesLeft,
            "psrlq" => Self::ShiftHalvesRight,
            "cvttsd2si" => Self::DoubleToInteger,
            "subsd" => Self::SubtractDouble,
            "minsd" => Self::MinimumDouble,
            "cvtss2sd" => Self::FloatToDouble,
            "cvtsd2ss" => Self::DoubleToFloat,
            "cvtps2pd" => Self::FloatsToDoubles,
            "cvtpd2ps" => Self::DoublesToFloats,
            "movmskpd" => Self::DoubleSignMask,
            "rsqrtss" => Self::ReciprocalSquareRootScalar,
            "minps" => Self::MinimumPacked,
            "maxps" => Self::MaximumPacked,
            "cmpeqps" => Self::EqualPacked,
            "cmpneqps" => Self::NotEqualPacked,
            "cmpleps" => Self::LessEqualPacked,
            "cmpnleps" => Self::NotLessEqualPacked,
            "blendvps" => Self::Blend,
            _ => return None,
        })
    }

    /// The value a byte shift by whole lanes or a lane shuffle gives when an input holds the
    /// halves of a pointer: it moves them as it moves bits, so the pointer stays a pointer.
    /// `None` when the inputs are bits, the shift cuts a lane, or it is another instruction.
    fn moved_lanes(
        self,
        input: &impl Fn(usize) -> Result<Value, MachineError>,
        bits: &impl Fn(usize) -> Result<u128, MachineError>,
    ) -> Result<Option<Value>, MachineError> {
        let lane = u128::from(FLOAT_BYTES);
        let (first, second, pick) = match self {
            Self::Shuffle => (input(0)?, input(1)?, bits(2)?),
            Self::ShuffleIntegers => (input(0)?, input(0)?, bits(1)?),
            Self::ShiftBytesLeft | Self::ShiftBytesRight => {
                let (vector, count) = (input(0)?, bits(1)?);
                if matches!(vector, Value::Bits(_)) || !count.is_multiple_of(lane) {
                    return Ok(None);
                }
                let lanes = vector.vector_lanes()?;
                let by = usize::try_from(count / lane).unwrap_or(FLOAT_LANES);
                let moved = std::array::from_fn(|number| {
                    let from = if self == Self::ShiftBytesRight {
                        number.checked_add(by)
                    } else {
                        number.checked_sub(by)
                    };
                    from.and_then(|from| lanes.get(from).copied())
                        .unwrap_or(LaneOf::Bits(0))
                });
                return Value::of_vector_lanes(moved).map(Some);
            }
            _ => return Ok(None),
        };
        if matches!((first, second), (Value::Bits(_), Value::Bits(_))) {
            return Ok(None);
        }
        let (first, second) = (first.vector_lanes()?, second.vector_lanes()?);
        let picked = |number: u32| (pick >> (2 * number) & 3) as usize;
        Value::of_vector_lanes([
            first[picked(0)],
            first[picked(1)],
            second[picked(2)],
            second[picked(3)],
        ])
        .map(Some)
    }

    /// The result of a bit instruction on the marks of a heap address ([`POINTER_MARKS`]);
    /// `None` when it is none of those.
    fn marked(self, size: u32, first: Value, second: Option<Value>) -> Option<Value> {
        let on_heap = |address: Address| matches!(address.region, Region::Heap(_));
        let with = |address: Address, offset: i64| {
            Value::Address(Address {
                region: address.region,
                offset,
            })
        };
        let cleared = |address: Address, by: u128| {
            alignment_of(by)
                .filter(|alignment| *alignment <= POINTER_MARKS + 1)
                .map(|alignment| Address {
                    region: address.region,
                    offset: address.offset & -alignment,
                })
        };
        let unmixed = |address: Address, same: Address, other: Address| {
            let marks = address.offset ^ same.offset;
            (address.region == same.region && (0..=POINTER_MARKS).contains(&marks))
                .then(|| with(other, other.offset ^ marks))
        };
        match (self, first, second?) {
            (Self::And, Value::Address(address) | Value::LowAddress(address), Value::Bits(by))
            | (Self::And, Value::Bits(by), Value::Address(address) | Value::LowAddress(address))
                if on_heap(address) =>
            {
                match marks_of(by) {
                    Some(marks) => Some(Value::Bits((address.offset & marks) as u128)),
                    None if size == QWORD => cleared(address, by).map(Value::Address),
                    None => None,
                }
            }
            (Self::Or, Value::Address(address), Value::Bits(by))
            | (Self::Or, Value::Bits(by), Value::Address(address))
                if size == QWORD && on_heap(address) =>
            {
                marks_of(by).map(|marks| with(address, address.offset | marks))
            }
            (Self::Xor, Value::Address(address), Value::Bits(by))
            | (Self::Xor, Value::Bits(by), Value::Address(address))
                if size == QWORD && on_heap(address) =>
            {
                marks_of(by).map(|marks| with(address, address.offset ^ marks))
            }
            (Self::Xor, Value::Address(first), Value::Address(second))
                if size == QWORD && on_heap(first) && on_heap(second) =>
            {
                let marks = first.offset ^ second.offset;
                Some(
                    if first.region == second.region && (0..=POINTER_MARKS).contains(&marks) {
                        Value::Bits(marks as u128)
                    } else {
                        Value::Mixed(first, second)
                    },
                )
            }
            // The low bytes stay what they are: only their marks are known.
            (Self::SignExtend, Value::LowAddress(address), Value::Bits(_)) => {
                Some(Value::LowAddress(address))
            }
            (Self::Xor, Value::LowAddress(first), Value::Address(second))
            | (Self::Xor, Value::Address(second), Value::LowAddress(first))
                if size == QWORD && on_heap(second) =>
            {
                Some(Value::LowMixed(first, second))
            }
            (Self::And, Value::LowMixed(first, second), Value::Bits(by)) if size == QWORD => {
                Some(Value::LowMixed(cleared(first, by)?, cleared(second, by)?))
            }
            (Self::Xor, Value::LowAddress(address), Value::LowMixed(same, other))
            | (Self::Xor, Value::LowMixed(same, other), Value::LowAddress(address))
                if size == QWORD =>
            {
                unmixed(address, same, other)
            }
            (Self::And, Value::Mixed(first, second), Value::Bits(by)) if size == QWORD => {
                Some(Value::Mixed(cleared(first, by)?, cleared(second, by)?))
            }
            (Self::Xor, Value::Address(address), Value::Mixed(first, second))
            | (Self::Xor, Value::Mixed(first, second), Value::Address(address))
                if size == QWORD =>
            {
                [(first, second), (second, first)]
                    .into_iter()
                    .find_map(|(same, other)| unmixed(address, same, other))
            }
            _ => None,
        }
    }

    /// What [`Instruction::apply`] gives for two inputs that are bits of one word, for the
    /// instructions the scripts run most; `None` for any other, and where only `apply` tells. The
    /// compiler makes each of them from [`Instruction::computed`] on its own, with nothing left
    /// of the others.
    #[inline]
    pub(super) fn apply_words(self, size: u32, first: u64, second: Option<u64>) -> Option<u128> {
        let bits = |number: usize| match number {
            0 => Ok(first.into()),
            _ => second
                .map(u128::from)
                .ok_or(MachineError::MissingInput(self, number)),
        };
        let input = |number: usize| bits(number).map(Value::Bits);
        macro_rules! alone {
            ($($instruction:ident)*) => {
                match self {
                    $(Self::$instruction => Self::$instruction.computed(size, false, input, bits),)*
                    _ => return None,
                }
            };
        }
        let result = alone! {
            Add Sub Or And Xor Increment Decrement ShiftLeft ShiftRight ShiftRightSigned
            MultiplySigned MultiplySignedHigh SignExtend
            AddScalar SubtractScalar MultiplyScalar DivideScalar MinimumScalar MaximumScalar
        };
        match result {
            Ok(Value::Bits(bits)) => Some(bits),
            _ => None,
        }
    }

    /// The result of `size` bytes from inputs that are all bits: what [`Instruction::apply`]
    /// gives for them.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when an input is missing or the result is undefined.
    #[inline]
    pub(super) fn apply_bits(
        self,
        size: u32,
        inputs: [Option<u128>; 3],
    ) -> Result<u128, MachineError> {
        let bits = |number: usize| inputs[number].ok_or(MachineError::MissingInput(self, number));
        let input = |number: usize| bits(number).map(Value::Bits);
        self.computed(size, inputs[2].is_some(), input, bits)?
            .bits()
    }

    /// The result of `size` bytes from `inputs`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when an input is missing or of the wrong kind.
    pub fn apply(self, size: u32, inputs: [Option<Value>; 3]) -> Result<Value, MachineError> {
        let input = |number: usize| {
            inputs[number]
                .ok_or(MachineError::MissingInput(self, number))?
                .low_bytes(size)
        };
        let bits = |number: usize| input(number)?.bits();
        // A pointer stepped by one (`inc qword [vector + 8]`) stays a pointer.
        if let (Self::Increment | Self::Decrement, Value::Address(address)) = (self, input(0)?) {
            return Ok(Value::Address(address.at(if self == Self::Increment {
                1
            } else {
                -1
            })));
        }
        // A frame pointer aligned down (`and rbp, -32` in `FUN_1448a4810`) stays a pointer of
        // its frame: the frame's entry stack pointer is [`ENTRY_STACK_MISALIGNMENT`] past a
        // multiple of [`FRAME_ALIGNMENT`], one of the places the calling convention allows.
        if let (Self::And, QWORD) = (self, size)
            && let (Value::Address(address), Value::Bits(by)) = (input(0)?, input(1)?)
            && matches!(address.region, Region::Frame(_))
            && let Some(alignment) = alignment_of(by)
        {
            let entry_based = address.offset.wrapping_add(ENTRY_STACK_MISALIGNMENT);
            return Ok(Value::Address(Address {
                region: address.region,
                offset: (entry_based & !(alignment - 1)).wrapping_sub(ENTRY_STACK_MISALIGNMENT),
            }));
        }
        if let Some(value) = self.marked(size, input(0)?, inputs[1]) {
            return Ok(value);
        }
        // Address arithmetic: an address plus or minus a number stays an address; the
        // difference of two addresses of one region is a number; a number less an address is
        // the address's negative, and that plus an address of its region is a number.
        if matches!(self, Self::Add | Self::Sub) {
            match (input(0)?, input(1)?) {
                (Value::Bits(by), Value::Address(address)) if self == Self::Sub => {
                    return Ok(Value::Negated(
                        address.at((signed(by, size) as i64).wrapping_neg()),
                    ));
                }
                (Value::Negated(negated), Value::Bits(by)) => {
                    let by = signed(by, size) as i64;
                    let by = if self == Self::Sub {
                        by
                    } else {
                        by.wrapping_neg()
                    };
                    return Ok(Value::Negated(negated.at(by)));
                }
                (Value::Bits(by), Value::Negated(negated)) if self == Self::Add => {
                    return Ok(Value::Negated(
                        negated.at((signed(by, size) as i64).wrapping_neg()),
                    ));
                }
                (Value::Address(address), Value::Negated(negated))
                | (Value::Negated(negated), Value::Address(address))
                    if self == Self::Add && address.region == negated.region =>
                {
                    return Ok(Value::Bits(
                        address.offset.wrapping_sub(negated.offset) as u128 & mask(size),
                    ));
                }
                (Value::Address(first), Value::Address(second))
                    if self == Self::Sub && first.region == second.region =>
                {
                    return Ok(Value::Bits(
                        first.offset.wrapping_sub(second.offset) as u128 & mask(size),
                    ));
                }
                // The low four bytes of two ends of one list give its byte count (Observed:
                // `FUN_1461eae70` counts its list of flags so).
                (Value::LowAddress(first), Value::LowAddress(second))
                    if self == Self::Sub && size == DWORD && first.region == second.region =>
                {
                    return Ok(Value::Bits(
                        first.offset.wrapping_sub(second.offset) as u128 & mask(size),
                    ));
                }
                (Value::Address(first), Value::Address(second)) if self == Self::Sub => {
                    return Ok(Value::Difference(first, second));
                }
                (Value::Address(address), Value::Difference(first, second))
                | (Value::Difference(first, second), Value::Address(address))
                    if self == Self::Add && address.region == second.region =>
                {
                    return Ok(Value::Address(
                        first.at(address.offset.wrapping_sub(second.offset)),
                    ));
                }
                (Value::Address(address), Value::Bits(by)) => {
                    let by = signed(by, size) as i64;
                    let by = if self == Self::Sub {
                        by.wrapping_neg()
                    } else {
                        by
                    };
                    return Ok(Value::Address(address.at(by)));
                }
                (Value::Bits(by), Value::Address(address)) if self == Self::Add => {
                    return Ok(Value::Address(address.at(signed(by, size) as i64)));
                }
                _ => {}
            }
        }
        // A byte shift by whole lanes, or a lane shuffle, of a vector that holds the halves of
        // a pointer moves them as it moves bits, so the pointer stays a pointer.
        if let Some(moved) = self.moved_lanes(&input, &bits)? {
            return Ok(moved);
        }
        self.computed(size, inputs[2].is_some(), input, bits)
    }

    /// The result of `size` bytes, computed from the bits of the inputs; `three`: it has a third.
    #[inline(always)]
    fn computed(
        self,
        size: u32,
        three: bool,
        input: impl Fn(usize) -> Result<Value, MachineError>,
        bits: impl Fn(usize) -> Result<u128, MachineError>,
    ) -> Result<Value, MachineError> {
        let shift_count = |number: usize| -> Result<u32, MachineError> {
            let wide = size >= QWORD;
            Ok((bits(number)? as u32) & if wide { 0x3f } else { 0x1f })
        };
        let width = size * BITS_PER_BYTE;
        let result = match self {
            Self::Add => bits(0)?.wrapping_add(bits(1)?),
            Self::Sub => bits(0)?.wrapping_sub(bits(1)?),
            Self::SubtractBorrow => {
                let borrow = match input(2)? {
                    Value::Flags(flags) => flags.holds(Condition::B)?,
                    other => return Err(MachineError::NotFlags(other)),
                };
                bits(0)?
                    .wrapping_sub(bits(1)?)
                    .wrapping_sub(u128::from(borrow))
            }
            Self::Or => bits(0)? | bits(1)?,
            Self::And => bits(0)? & bits(1)?,
            Self::Xor => bits(0)? ^ bits(1)?,
            Self::Increment => bits(0)?.wrapping_add(1),
            Self::Decrement => bits(0)?.wrapping_sub(1),
            Self::Negate => 0u128.wrapping_sub(bits(0)?),
            Self::ShiftLeft => (bits(0)? & mask(size)) << shift_count(1)?,
            Self::ShiftRight => (bits(0)? & mask(size)) >> shift_count(1)?,
            Self::ShiftRightSigned => (signed(bits(0)?, size) >> shift_count(1)?) as u128,
            Self::RotateLeft | Self::RotateRight => {
                let count = shift_count(1)? % width;
                let count = if self == Self::RotateLeft {
                    count
                } else {
                    (width - count) % width
                };
                let value = bits(0)? & mask(size);
                if count == 0 {
                    value
                } else {
                    value << count | value >> (width - count)
                }
            }
            Self::MultiplySigned => {
                let (first, second) = if three { (1, 2) } else { (0, 1) };
                signed(bits(first)?, size).wrapping_mul(signed(bits(second)?, size)) as u128
            }
            Self::MultiplySignedHigh => {
                (signed(bits(0)?, size).wrapping_mul(signed(bits(1)?, size)) >> width) as u128
            }
            Self::Multiply => (bits(0)? & mask(size)).wrapping_mul(bits(1)? & mask(size)),
            Self::MultiplyHigh => {
                (bits(0)? & mask(size)).wrapping_mul(bits(1)? & mask(size)) >> width
            }
            Self::SignExtend => signed(bits(0)?, bits(1)? as u32) as u128,
            Self::BitSet => bits(0)? | 1 << first_bits_bit(bits(1)?, size),
            Self::BitClear => bits(0)? & !(1 << first_bits_bit(bits(1)?, size)),
            Self::AddScalar => scalar(bits(0)?, bits(1)?, |a, b| a + b),
            Self::SubtractScalar => scalar(bits(0)?, bits(1)?, |a, b| a - b),
            Self::MultiplyScalar => scalar(bits(0)?, bits(1)?, |a, b| a * b),
            Self::DivideScalar => scalar(bits(0)?, bits(1)?, |a, b| a / b),
            // minss and maxss give the second value when either is not a number or both are 0.
            Self::MinimumScalar => scalar(bits(0)?, bits(1)?, |a, b| if a < b { a } else { b }),
            Self::MaximumScalar => scalar(bits(0)?, bits(1)?, |a, b| if a > b { a } else { b }),
            Self::SquareRootScalar => scalar(bits(0)?, bits(1)?, |_, b| b.sqrt()),
            Self::LessEqualScalar => {
                let on = lane(bits(0)?, 0) <= lane(bits(1)?, 0);
                with_low_float(bits(0)?, if on { u32::MAX } else { 0 })
            }
            Self::AddPacked => packed(bits(0)?, bits(1)?, |a, b| a + b),
            Self::SubtractPacked => packed(bits(0)?, bits(1)?, |a, b| a - b),
            Self::MultiplyPacked => packed(bits(0)?, bits(1)?, |a, b| a * b),
            Self::DividePacked => packed(bits(0)?, bits(1)?, |a, b| a / b),
            Self::LessPacked => {
                let (first, second) = (lanes(bits(0)?), lanes(bits(1)?));
                of_masks(std::array::from_fn(|number| first[number] < second[number]))
            }
            Self::SquareRootPacked => of_lanes(lanes(bits(0)?).map(f32::sqrt)),
            Self::ReciprocalSquareRootPacked => {
                of_lanes(lanes(bits(0)?).map(rough_reciprocal_square_root))
            }
            Self::IntegersToFloats => {
                of_lanes(lanes(bits(0)?).map(|value| value.to_bits() as i32 as f32))
            }
            Self::SignMask => lanes(bits(0)?)
                .iter()
                .enumerate()
                .fold(0, |mask, (number, value)| {
                    mask | u128::from(value.to_bits() >> SIGN_BIT_32) << number
                }),
            Self::FloatToInteger => float_to_integer(f64::from(lane(bits(0)?, 0)), size),
            Self::IntegerToFloat => {
                let integer = signed(bits(1)?, bits(2)? as u32);
                with_low_float(bits(0)?, (integer as f32).to_bits())
            }
            Self::UnpackLow => {
                let (first, second) = (lanes(bits(0)?), lanes(bits(1)?));
                of_lanes([first[0], second[0], first[1], second[1]])
            }
            Self::Shuffle => {
                let (first, second, pick) = (lanes(bits(0)?), lanes(bits(1)?), bits(2)? as usize);
                of_lanes([
                    first[pick & 3],
                    first[pick >> 2 & 3],
                    second[pick >> 4 & 3],
                    second[pick >> 6 & 3],
                ])
            }
            Self::ShiftBytesRight => {
                let count = (bits(1)? as u32).min(VECTOR) * BITS_PER_BYTE;
                bits(0)?.checked_shr(count).unwrap_or(0)
            }
            Self::Not => !bits(0)?,
            Self::SignFill => {
                if top_bit(bits(0)? & mask(size), size) {
                    u128::MAX
                } else {
                    0
                }
            }
            Self::SignExtendHalf => signed(bits(0)?, size / 2) as u128,
            Self::DivideSigned | Self::DivideSignedRemainder => {
                // The dividend is c (high) and a (low) of `size` bytes each; the processor
                // faults on a divide by 0 or a quotient out of range.
                let divisor = signed(bits(1)?, size);
                let dividend = signed(bits(2)?, size) << width | (bits(0)? & mask(size)) as i128;
                if divisor == 0 {
                    return Err(MachineError::Undefined(self));
                }
                let quotient = dividend / divisor;
                if signed(quotient as u128 & mask(size), size) != quotient {
                    return Err(MachineError::Undefined(self));
                }
                if self == Self::DivideSigned {
                    quotient as u128
                } else {
                    (dividend % divisor) as u128
                }
            }
            Self::Divide | Self::DivideRemainder => {
                // The processor faults on a divide by 0 or a quotient wider than `size` bytes.
                let divisor = bits(1)? & mask(size);
                let dividend = (bits(2)? & mask(size)) << width | (bits(0)? & mask(size));
                if divisor == 0 || dividend / divisor > mask(size) {
                    return Err(MachineError::Undefined(self));
                }
                if self == Self::Divide {
                    dividend / divisor
                } else {
                    dividend % divisor
                }
            }
            // bsf and bsr leave no defined result for 0.
            Self::LowestBit | Self::HighestBit => {
                let value = bits(0)? & mask(size);
                if value == 0 {
                    return Err(MachineError::Undefined(self));
                }
                u128::from(if self == Self::LowestBit {
                    value.trailing_zeros()
                } else {
                    u128::BITS - 1 - value.leading_zeros()
                })
            }
            Self::ReciprocalPacked => of_lanes(lanes(bits(0)?).map(rough_reciprocal)),
            // The qword moves keep each half whole, so a pointer stays a pointer.
            Self::UnpackLowHalves | Self::MoveLowToHigh | Self::UnpackHighHalves => {
                let half = i64::from(self == Self::UnpackHighHalves);
                return Value::of_halves(input(0)?.half(half)?, input(1)?.half(half)?);
            }
            Self::EqualBytes => {
                let (first, second) = (bits(0)?.to_le_bytes(), bits(1)?.to_le_bytes());
                u128::from_le_bytes(std::array::from_fn(|number| {
                    if first[number] == second[number] {
                        u8::MAX
                    } else {
                        0
                    }
                }))
            }
            Self::ByteSignMask => bits(0)?
                .to_le_bytes()
                .iter()
                .enumerate()
                .fold(0, |mask, (number, byte)| {
                    mask | u128::from(byte >> (BITS_PER_BYTE - 1)) << number
                }),
            Self::UnpackLowBytes => interleave_low(bits(0)?, bits(1)?, 1),
            Self::UnpackLowWords => interleave_low(bits(0)?, bits(1)?, 2),
            Self::UnpackHigh => {
                let (first, second) = (lanes(bits(0)?), lanes(bits(1)?));
                of_lanes([first[2], second[2], first[3], second[3]])
            }
            Self::ShuffleIntegers => {
                let (value, pick) = (bits(0)?, bits(1)? as u32);
                let lane_width = FLOAT_BYTES * BITS_PER_BYTE;
                (0..FLOAT_LANES as u32).fold(0, |result, number| {
                    let picked = pick >> (2 * number) & 3;
                    result
                        | (value >> (picked * lane_width) & mask(FLOAT_BYTES))
                            << (number * lane_width)
                })
            }
            Self::AddHalves => {
                let half = QWORD * BITS_PER_BYTE;
                let (first, second) = (bits(0)?, bits(1)?);
                let low = (first as u64).wrapping_add(second as u64);
                let high = ((first >> half) as u64).wrapping_add((second >> half) as u64);
                u128::from(low) | u128::from(high) << half
            }
            Self::AndNot => !bits(0)? & bits(1)?,
            Self::AddDouble => scalar_double(bits(0)?, bits(1)?, |a, b| a + b),
            Self::MultiplyDouble => scalar_double(bits(0)?, bits(1)?, |a, b| a * b),
            Self::DivideDouble => scalar_double(bits(0)?, bits(1)?, |a, b| a / b),
            Self::IntegerToDouble => {
                let integer = signed(bits(1)?, bits(2)? as u32);
                with_low_double(bits(0)?, (integer as f64).to_bits())
            }
            Self::IntegersToDoubles => {
                let value = bits(0)?;
                let double = |number: u32| {
                    let integer = (value >> (number * FLOAT_BYTES * BITS_PER_BYTE)) as u32 as i32;
                    u128::from(f64::from(integer).to_bits())
                };
                double(0) | double(1) << (QWORD * BITS_PER_BYTE)
            }
            Self::GreaterBytes => {
                let (first, second) = (bits(0)?.to_le_bytes(), bits(1)?.to_le_bytes());
                u128::from_le_bytes(std::array::from_fn(|number| {
                    if first[number] as i8 > second[number] as i8 {
                        u8::MAX
                    } else {
                        0
                    }
                }))
            }
            Self::ShiftLanesLeft | Self::ShiftLanesRight => {
                let (value, count) = (bits(0)?, bits(1)?);
                let lane_width = FLOAT_BYTES * BITS_PER_BYTE;
                (0..FLOAT_LANES as u32).fold(0, |result, number| {
                    let integer = (value >> (number * lane_width)) as u32;
                    // A count past the lane clears it.
                    let shifted = match u32::try_from(count) {
                        Ok(count) if count < lane_width => {
                            if self == Self::ShiftLanesLeft {
                                integer << count
                            } else {
                                integer >> count
                            }
                        }
                        _ => 0,
                    };
                    result | u128::from(shifted) << (number * lane_width)
                })
            }
            Self::ShiftBytesLeft => {
                let count = (bits(1)? as u32).min(VECTOR) * BITS_PER_BYTE;
                bits(0)?.checked_shl(count).unwrap_or(0)
            }
            Self::AddLanes | Self::MultiplyLanes => {
                let (first, second) = (integer_lanes(bits(0)?), integer_lanes(bits(1)?));
                of_integer_lanes(std::array::from_fn(|number| {
                    if self == Self::AddLanes {
                        first[number].wrapping_add(second[number])
                    } else {
                        first[number].wrapping_mul(second[number])
                    }
                }))
            }
            Self::MultiplyEvenLanes => {
                let (first, second) = (integer_lanes(bits(0)?), integer_lanes(bits(1)?));
                let product = |number: usize| u64::from(first[number]) * u64::from(second[number]);
                u128::from(product(0)) | u128::from(product(2)) << (QWORD * BITS_PER_BYTE)
            }
            Self::InsertLane => {
                let mut integers = integer_lanes(bits(0)?);
                integers[bits(2)? as usize % FLOAT_LANES] = bits(1)? as u32;
                of_integer_lanes(integers)
            }
            Self::ExtractLane => {
                u128::from(integer_lanes(bits(0)?)[bits(1)? as usize % FLOAT_LANES])
            }
            Self::ShiftHalvesLeft | Self::ShiftHalvesRight => {
                let (value, count) = (bits(0)?, bits(1)? as u64);
                let half_width = QWORD * BITS_PER_BYTE;
                let shift = |half: u64| -> u64 {
                    // A count past the half clears it.
                    match u32::try_from(count) {
                        Ok(count) if count < half_width => {
                            if self == Self::ShiftHalvesLeft {
                                half << count
                            } else {
                                half >> count
                            }
                        }
                        _ => 0,
                    }
                };
                u128::from(shift(value as u64))
                    | u128::from(shift((value >> half_width) as u64)) << half_width
            }
            Self::DoubleToInteger => float_to_integer(f64::from_bits(bits(0)? as u64), size),
            Self::SubtractDouble => scalar_double(bits(0)?, bits(1)?, |a, b| a - b),
            // minsd gives the second value when either is not a number or both are 0.
            Self::MinimumDouble => {
                scalar_double(bits(0)?, bits(1)?, |a, b| if a < b { a } else { b })
            }
            Self::FloatToDouble => {
                with_low_double(bits(0)?, f64::from(lane(bits(1)?, 0)).to_bits())
            }
            Self::DoubleToFloat => {
                with_low_float(bits(0)?, (f64::from_bits(bits(1)? as u64) as f32).to_bits())
            }
            Self::FloatsToDoubles => {
                let value = bits(0)?;
                u128::from(f64::from(lane(value, 0)).to_bits())
                    | u128::from(f64::from(lane(value, 1)).to_bits()) << (QWORD * BITS_PER_BYTE)
            }
            Self::DoublesToFloats => {
                let value = bits(0)?;
                let float = |half: u32| {
                    u128::from((f64::from_bits((value >> half) as u64) as f32).to_bits())
                };
                float(0) | float(QWORD * BITS_PER_BYTE) << (FLOAT_BYTES * BITS_PER_BYTE)
            }
            Self::DoubleSignMask => {
                let value = bits(0)?;
                let half_width = QWORD * BITS_PER_BYTE;
                (value >> (half_width - 1) & 1) | (value >> (2 * half_width - 1) & 1) << 1
            }
            Self::ReciprocalSquareRootScalar => {
                scalar(bits(0)?, bits(1)?, |_, b| rough_reciprocal_square_root(b))
            }
            // minps and maxps give the second value when either is not a number or both are 0.
            Self::MinimumPacked => packed(bits(0)?, bits(1)?, |a, b| if a < b { a } else { b }),
            Self::MaximumPacked => packed(bits(0)?, bits(1)?, |a, b| if a > b { a } else { b }),
            Self::EqualPacked
            | Self::NotEqualPacked
            | Self::LessEqualPacked
            | Self::NotLessEqualPacked => {
                let (first, second) = (lanes(bits(0)?), lanes(bits(1)?));
                of_masks(std::array::from_fn(|number| {
                    let (a, b) = (first[number], second[number]);
                    match self {
                        Self::EqualPacked => a == b,
                        Self::NotEqualPacked => a != b,
                        Self::LessEqualPacked => a <= b,
                        _ => !matches!(a.partial_cmp(&b), Some(Ordering::Less | Ordering::Equal)),
                    }
                }))
            }
            Self::Blend => {
                let (first, second, mask) = (
                    integer_lanes(bits(0)?),
                    integer_lanes(bits(1)?),
                    integer_lanes(bits(2)?),
                );
                of_integer_lanes(std::array::from_fn(|number| {
                    if mask[number] >> SIGN_BIT_32 == 1 {
                        second[number]
                    } else {
                        first[number]
                    }
                }))
            }
        };
        Ok(Value::Bits(result & mask(size)))
    }
}

/// The integer of a float, truncated; out of range gives the "integer indefinite" (the lowest
/// value of the size), as the processor does.
fn float_to_integer(value: f64, size: u32) -> u128 {
    let width = size.clamp(1, QWORD) * BITS_PER_BYTE;
    let limit = 2f64.powi(i32::try_from(width).unwrap_or(64) - 1);
    let truncated = value.trunc();
    if truncated.is_nan() || truncated >= limit || truncated < -limit {
        1u128 << (width - 1)
    } else {
        truncated as i64 as u128 & mask(size)
    }
}

/// The low `size`-byte elements of `first` and `second`, interleaved (`punpckl*`).
fn interleave_low(first: u128, second: u128, size: u32) -> u128 {
    let width = size * BITS_PER_BYTE;
    (0..VECTOR / size / 2).fold(0, |result, number| {
        let element = |value: u128| value >> (number * width) & mask(size);
        result
            | element(first) << (2 * number * width)
            | element(second) << ((2 * number + 1) * width)
    })
}

fn with_low_double(old: u128, low: u64) -> u128 {
    old & !mask(QWORD) | u128::from(low)
}

fn scalar_double(first: u128, second: u128, operation: impl Fn(f64, f64) -> f64) -> u128 {
    let double = |value: u128| f64::from_bits(value as u64);
    with_low_double(first, operation(double(first), double(second)).to_bits())
}

fn scalar(first: u128, second: u128, operation: impl Fn(f32, f32) -> f32) -> u128 {
    with_low_float(first, operation(lane(first, 0), lane(second, 0)).to_bits())
}

fn packed(first: u128, second: u128, operation: impl Fn(f32, f32) -> f32) -> u128 {
    let (first, second) = (lanes(first), lanes(second));
    of_lanes(std::array::from_fn(|number| {
        operation(first[number], second[number])
    }))
}

/// 1 / sqrt(`value`) as `rsqrtss` and `rsqrtps` of an Intel processor give it, up to 1.5 / 4096
/// off: the script compares angles that are nearer than that. An AMD processor gives other values,
/// so the server computes them. Observed (Core i7-14700K, all 2^32 values, 0 differ)
pub(super) fn rough_reciprocal_square_root(value: f32) -> f32 {
    if value < 0.0 && value.is_normal() || value == f32::NEG_INFINITY {
        return -f32::NAN;
    }
    rough(value, ROOT_CELL_BITS, |middle| 1.0 / middle.sqrt())
}

/// 1 / `value` as `rcpps` of an Intel processor gives it, as rough as
/// [`rough_reciprocal_square_root`]
fn rough_reciprocal(value: f32) -> f32 {
    rough(value, RECIPROCAL_CELL_BITS, |middle| 1.0 / middle)
}

/// `answer` at the middle of the cell of `value`, rounded to 13 binary digits.
fn rough(value: f32, cell_bits: u32, answer: impl Fn(f64) -> f64) -> f32 {
    if value.is_nan() {
        return value + value;
    }
    if !value.is_normal() {
        // a subnormal value counts as 0
        return if value.is_infinite() {
            0.0_f32
        } else {
            f32::INFINITY
        }
        .copysign(value);
    }
    let cell = value.to_bits() >> cell_bits << cell_bits;
    let middle = f32::from_bits(cell | 1 << (cell_bits - 1));
    let half = 1 << (ROUGH_DROPPED_BITS - 1);
    let bits = (answer(f64::from(middle)).to_bits() + half) >> ROUGH_DROPPED_BITS;
    // Exact: 13 digits.
    #[allow(clippy::cast_possible_truncation)]
    let rounded = f64::from_bits(bits << ROUGH_DROPPED_BITS) as f32;
    if rounded.is_normal() {
        rounded
    } else {
        0.0_f32.copysign(value)
    }
}

#[cfg(test)]
mod tests {
    use nw_content::player_script::CONDITIONS;

    use super::*;

    /// The short way to a condition gives what the flags give.
    #[test]
    fn a_condition_holds_as_its_flags_say() {
        const NOT_A_NUMBER: u64 = 0x7fc0_0000;
        let values = [
            0,
            1,
            0x7f,
            0x80,
            NOT_A_NUMBER,
            0xffff_ffff,
            0x8000_0000,
            0x7fff_ffff_ffff_ffff,
            0x8000_0000_0000_0000,
            1.5f32.to_bits().into(),
            (-1.5f32).to_bits().into(),
            u64::MAX,
        ];
        for (kind, size) in [FlagKind::Cmp, FlagKind::Test, FlagKind::Ucomiss]
            .into_iter()
            .flat_map(|kind| [BYTE, WORD, DWORD, QWORD, VECTOR].map(|size| (kind, size)))
        {
            for (first, second) in values
                .iter()
                .flat_map(|first| values.iter().map(move |second| (first, second)))
            {
                for (condition, _) in CONDITIONS {
                    if let Some(holds) = holds_of_words(kind, condition, *first, *second, size) {
                        let [first, second] =
                            [*first, *second].map(|bits| Value::Bits(bits.into()));
                        assert_eq!(
                            flags_of(kind, first, second, size)
                                .and_then(|flags| flags.holds(condition)),
                            Ok(holds),
                            "{kind:?} {condition:?} of {first:?} and {second:?}, {size} bytes"
                        );
                    }
                }
            }
        }
    }

    /// Bits alone take a short way to the same result.
    #[test]
    fn bits_apply_as_values_do() {
        const VALUES: [u128; 5] = [0, 3, 0x8000_0000, 0x3f80_0000_4000_0000, u128::MAX / 7];
        for text in [
            "add",
            "sub",
            "and",
            "or",
            "xor",
            "inc",
            "dec",
            "neg",
            "shl",
            "shr",
            "sar",
            "imul",
            "imul_high",
            "movsx",
            "addss",
            "subss",
            "mulss",
            "divss",
            "minss",
            "maxss",
            "addps",
            "shufps",
            "pshufd",
            "psrldq",
            "movlhps",
            "div",
            "bsf",
            "cvttss2si",
        ] {
            let instruction = Instruction::of_mnemonic(text).unwrap();
            for size in [DWORD, QWORD, VECTOR] {
                for (first, second) in VALUES
                    .iter()
                    .flat_map(|first| VALUES.map(|second| (*first, second)))
                {
                    for given in [
                        [Some(first), None, None],
                        [Some(first), Some(second), None],
                        [Some(first), Some(second), Some(DWORD.into())],
                    ] {
                        // The code extends from a size, and divides and
                        // multiplies two registers of one.
                        if (text == "movsx" && second > u128::from(VECTOR))
                            || (matches!(text, "div" | "imul_high") && size == VECTOR)
                        {
                            continue;
                        }
                        assert_eq!(
                            instruction.apply_bits(size, given).map(Value::Bits),
                            instruction.apply(size, given.map(|bits| bits.map(Value::Bits))),
                            "{text} of {given:x?}, {size} bytes"
                        );
                        if let [Some(first), second, None] = given
                            && let Ok(first) = u64::try_from(first)
                            && let Ok(second) = second.map(u64::try_from).transpose()
                            && let Some(words) = instruction.apply_words(size, first, second)
                        {
                            assert_eq!(
                                Ok(words),
                                instruction.apply_bits(size, given),
                                "{text} of the words {given:x?}, {size} bytes"
                            );
                        }
                    }
                }
            }
        }
    }

    fn bits(value: u128) -> Option<Value> {
        Some(Value::Bits(value))
    }

    fn floats(values: [f32; FLOAT_LANES]) -> Option<Value> {
        bits(of_lanes(values))
    }

    #[test]
    fn integer_instructions_keep_their_size() {
        assert_eq!(
            Instruction::Add
                .apply(4, [bits(0xffff_ffff), bits(2), None])
                .unwrap(),
            Value::Bits(1)
        );
        assert_eq!(
            Instruction::Negate.apply(1, [bits(1), None, None]).unwrap(),
            Value::Bits(0xff)
        );
        assert_eq!(
            Instruction::ShiftRightSigned
                .apply(4, [bits(0x8000_0000), bits(4), None])
                .unwrap(),
            Value::Bits(0xf800_0000)
        );
        assert_eq!(
            Instruction::RotateLeft
                .apply(4, [bits(0xffff_fffe), bits(33), None])
                .unwrap(),
            Value::Bits(0xffff_fffd)
        );
        assert_eq!(
            Instruction::RotateRight
                .apply(1, [bits(0x01), bits(1), None])
                .unwrap(),
            Value::Bits(0x80)
        );
        assert_eq!(
            Instruction::SignExtend
                .apply(8, [bits(0xfe), bits(1), None])
                .unwrap(),
            Value::Bits(u128::from(u64::MAX - 1))
        );
        assert_eq!(
            Instruction::MultiplySigned
                .apply(4, [bits(9), bits(3), bits(5)])
                .unwrap(),
            Value::Bits(15)
        );
        assert_eq!(
            Instruction::MultiplyHigh
                .apply(8, [bits(u128::from(u64::MAX)), bits(2), None])
                .unwrap(),
            Value::Bits(1)
        );
        assert_eq!(
            Instruction::BitSet
                .apply(4, [bits(0), bits(33), None])
                .unwrap(),
            Value::Bits(2)
        );
        assert_eq!(
            Instruction::SubtractBorrow
                .apply(
                    4,
                    [
                        bits(5),
                        bits(2),
                        Some(Value::Flags(Flags {
                            carry: true,
                            ..Flags::default()
                        }))
                    ]
                )
                .unwrap(),
            Value::Bits(2)
        );
    }

    /// An ordered tree keeps a node's colour in the lowest bit of its parent pointer.
    #[test]
    fn a_heap_pointer_keeps_a_mark() {
        const MARK: u128 = 1;
        const UNMARK: u128 = !1 & u64::MAX as u128;
        let node = |number, offset| {
            Value::Address(Address {
                region: Region::Heap(number),
                offset,
            })
        };
        let apply = |instruction: Instruction, first, second| {
            instruction.apply(QWORD, [Some(first), Some(second), None])
        };
        let (parent, marked) = (node(1, 0x20), node(1, 0x21));
        assert_eq!(
            apply(Instruction::Or, parent, Value::Bits(MARK)),
            Ok(marked)
        );
        assert_eq!(apply(Instruction::Or, Value::Bits(0), parent), Ok(parent));
        assert_eq!(
            apply(Instruction::And, marked, Value::Bits(UNMARK)),
            Ok(parent)
        );
        for (pointer, mark) in [(parent, 0), (marked, MARK)] {
            assert_eq!(
                apply(Instruction::And, pointer, Value::Bits(MARK)),
                Ok(Value::Bits(mark))
            );
            let low = pointer.part(0, BYTE).unwrap();
            let flags = flags_of(FlagKind::Test, low, Value::Bits(MARK), BYTE).unwrap();
            assert_eq!(flags.zero, mark == 0);
            assert!(low.bits().is_err());
        }
        let other = node(2, 0x41);
        let mixed = apply(Instruction::Xor, marked, other).unwrap();
        let unmarked = apply(Instruction::And, mixed, Value::Bits(UNMARK)).unwrap();
        assert_eq!(apply(Instruction::Xor, unmarked, marked), Ok(other));
        assert_eq!(apply(Instruction::Xor, parent, unmarked), Ok(node(2, 0x40)));
        assert_eq!(
            apply(Instruction::Xor, marked, parent),
            Ok(Value::Bits(MARK))
        );
        let low = marked.part(0, DWORD).unwrap();
        let stretched = apply(Instruction::SignExtend, low, Value::Bits(4)).unwrap();
        let mixed = apply(Instruction::Xor, stretched, node(2, 0x40)).unwrap();
        let unmarked = apply(Instruction::And, mixed, Value::Bits(UNMARK)).unwrap();
        assert_eq!(apply(Instruction::Xor, unmarked, stretched), Ok(other));
    }

    /// Observed: `FUN_1461eae70` counts the flags of a list by the low halves of its two ends.
    #[test]
    fn the_low_halves_of_two_ends_of_a_list_give_its_count() {
        const COUNT: i64 = 10;
        let low = |region, offset| {
            Value::Address(Address { region, offset })
                .part(0, DWORD)
                .unwrap()
        };
        let list = Region::Heap(3);
        let less = |end, start| Instruction::Sub.apply(DWORD, [Some(end), Some(start), None]);
        let (start, end) = (low(list, 0), low(list, COUNT));
        assert_eq!(less(end, start), Ok(Value::Bits(COUNT as u128)));
        let other = low(Region::Heap(4), 0);
        assert!(less(end, other).is_err(), "the ends of two lists");
    }

    #[test]
    fn an_address_moves_by_a_number() {
        let base = Address {
            region: Region::Object(3),
            offset: 0x10,
        };
        assert_eq!(
            Instruction::Add
                .apply(8, [Some(Value::Address(base)), bits(8), None])
                .unwrap(),
            Value::Address(base.at(8))
        );
        assert_eq!(
            Instruction::Sub
                .apply(
                    8,
                    [
                        Some(Value::Address(base.at(0x20))),
                        Some(Value::Address(base)),
                        None
                    ]
                )
                .unwrap(),
            Value::Bits(0x20)
        );
        assert!(
            Instruction::And
                .apply(8, [Some(Value::Address(base)), bits(1), None])
                .is_err()
        );
        assert_eq!(
            Instruction::Increment
                .apply(8, [Some(Value::Address(base)), None, None])
                .unwrap(),
            Value::Address(base.at(1))
        );
        assert_eq!(
            Instruction::Decrement
                .apply(8, [Some(Value::Address(base)), None, None])
                .unwrap(),
            Value::Address(base.at(-1))
        );
        // `8 - first`, then `last - 8` plus it: the distance from the first to the last.
        let negated = Instruction::Sub
            .apply(8, [bits(8), Some(Value::Address(base)), None])
            .unwrap();
        assert_eq!(negated, Value::Negated(base.at(-8)));
        let last = Instruction::Sub
            .apply(8, [Some(Value::Address(base.at(0x28))), bits(8), None])
            .unwrap();
        assert_eq!(
            Instruction::Add
                .apply(8, [Some(last), Some(negated), None])
                .unwrap(),
            Value::Bits(0x28)
        );
        assert!(
            Flags::of_value(negated, 8)
                .unwrap()
                .holds(Condition::S)
                .unwrap()
        );
        // `source - target`, and the target stepped by 0x10 plus it: the source stepped too.
        let source = Address {
            region: Region::Frame(2),
            offset: 0x20,
        };
        let difference = Instruction::Sub
            .apply(
                8,
                [
                    Some(Value::Address(source)),
                    Some(Value::Address(base)),
                    None,
                ],
            )
            .unwrap();
        assert_eq!(difference, Value::Difference(source, base));
        assert_eq!(
            Instruction::Add.apply(
                8,
                [Some(Value::Address(base.at(0x10))), Some(difference), None]
            ),
            Ok(Value::Address(source.at(0x10)))
        );
    }

    #[test]
    fn float_instructions_work_per_lane() {
        let double = |value: f64| u128::from(value.to_bits());
        let high = 7u128 << 64;
        assert_eq!(
            Instruction::AddDouble
                .apply(16, [bits(high | double(1.5)), bits(double(2.0)), None])
                .unwrap(),
            Value::Bits(high | double(3.5))
        );
        assert_eq!(
            Instruction::DivideDouble
                .apply(16, [bits(double(9.0)), bits(double(2.0)), None])
                .unwrap(),
            Value::Bits(double(4.5))
        );
        assert_eq!(
            Instruction::IntegerToDouble
                .apply(16, [bits(high), bits(u128::from(u32::MAX)), bits(4)])
                .unwrap(),
            Value::Bits(high | double(-1.0))
        );
        assert_eq!(
            Instruction::IntegersToDoubles
                .apply(16, [bits(u128::from(u32::MAX) | 3 << 32), None, None])
                .unwrap(),
            Value::Bits(double(-1.0) | double(3.0) << 64)
        );
        let low = Instruction::AddScalar
            .apply(
                VECTOR,
                [
                    floats([1.0, 7.0, 0.0, 0.0]),
                    floats([2.0, 9.0, 0.0, 0.0]),
                    None,
                ],
            )
            .unwrap();
        assert_eq!(lanes(low.bits().unwrap())[..2], [3.0, 7.0]);
        let shuffled = Instruction::Shuffle
            .apply(
                VECTOR,
                [
                    floats([1.0, 2.0, 3.0, 4.0]),
                    floats([5.0, 6.0, 7.0, 8.0]),
                    bits(0b00_01_10_11),
                ],
            )
            .unwrap();
        assert_eq!(lanes(shuffled.bits().unwrap()), [4.0, 3.0, 6.0, 5.0]);
        let converted = Instruction::IntegerToFloat
            .apply(VECTOR, [bits(0), bits(u128::from(u32::MAX)), bits(4)])
            .unwrap();
        assert_eq!(lane(converted.bits().unwrap(), 0), -1.0);
        assert_eq!(
            Instruction::FloatToInteger
                .apply(4, [Some(Value::of_float(-2.7)), None, None])
                .unwrap(),
            Value::Bits(0xffff_fffe)
        );
        assert_eq!(
            Instruction::FloatToInteger
                .apply(4, [Some(Value::of_float(3e9)), None, None])
                .unwrap(),
            Value::Bits(0x8000_0000)
        );
        assert_eq!(
            Instruction::SignMask
                .apply(4, [floats([-1.0, 1.0, -0.0, 2.0]), None, None])
                .unwrap(),
            Value::Bits(0b0101)
        );
        let (first, second) = (floats([1.0, 2.0, 3.0, 4.0]), floats([5.0, 6.0, 7.0, 8.0]));
        assert_eq!(
            Instruction::UnpackHigh.apply(16, [first, second, None]),
            Ok(floats([3.0, 7.0, 4.0, 8.0]).unwrap())
        );
        assert_eq!(
            Instruction::ReciprocalPacked.apply(16, [floats([2.0, 4.0, 0.5, -1.0]), None, None]),
            Ok(floats([2.0, 4.0, 0.5, -1.0].map(rough_reciprocal)).unwrap())
        );
    }

    /// the client's root and reciprocal are the rough ones of an Intel processor, on any machine.
    /// the angle test of a sprint's turn (`FUN_14489a7f0`) goes by their last bits at its limit,
    /// where a steady diagonal sprint is (client trace of 2026-12-24, record 3506). The bits are
    /// written down from a Core i7-14700K; a Ryzen 7 5800X gives 0.99987793 for 1
    #[test]
    fn the_rough_answers_are_those_of_an_intel_processor() {
        const ANSWERS: [(f32, u32, u32); 13] = [
            (0.25, 0x3fff_f000, 0x407f_f000),
            (0.5, 0x3fb4_f800, 0x3fff_f000),
            (0.999_999_94, 0x3f80_0800, 0x3f80_0800),
            (1.0, 0x3f7f_f000, 0x3f7f_f000),
            (2.0, 0x3f34_f800, 0x3eff_f000),
            (3.0, 0x3f13_c800, 0x3eaa_a000),
            (30.25, 0x3e3a_2800, 0x3d07_6000),
            (1234.5, 0x3ce9_2800, 0x3a54_5000),
            (0.0, 0x7f80_0000, 0x7f80_0000),
            (f32::INFINITY, 0, 0),
            (f32::MAX, 0x1f80_0800, 0),
            (-1.0, 0xffc0_0000, 0xbf7f_f000),
            (f32::NEG_INFINITY, 0xffc0_0000, 0x8000_0000),
        ];
        for (value, root, whole) in ANSWERS {
            let bits = rough_reciprocal_square_root(value).to_bits();
            assert_eq!(bits, root, "root of {value}: {bits:#x}");
            let bits = rough_reciprocal(value).to_bits();
            assert_eq!(bits, whole, "reciprocal of {value}: {bits:#x}");
        }
    }

    /// every cell of the processor's two tables, as one FNV-1a sum of its answers
    #[test]
    fn the_rough_answers_hold_in_every_cell() {
        const CELLS: u32 = 2_048;
        const FNV_START: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x100_0000_01b3;
        const HALF: u32 = 0x3f00_0000;
        const ONE: u32 = 0x3f80_0000;
        let sum = |answers: &dyn Fn(u32) -> f32| {
            (0..CELLS).fold(FNV_START, |sum, cell| {
                (sum ^ u64::from(answers(cell).to_bits())).wrapping_mul(FNV_PRIME)
            })
        };
        let roots = sum(&|cell| {
            rough_reciprocal_square_root(f32::from_bits(HALF + (cell << ROOT_CELL_BITS)))
        });
        let wholes =
            sum(&|cell| rough_reciprocal(f32::from_bits(ONE + (cell << RECIPROCAL_CELL_BITS))));
        assert_eq!(
            (roots, wholes),
            (0xc7f6_bc10_4544_bb25, 0xa1ac_b785_734e_1325)
        );
    }

    #[test]
    fn double_and_conversion_instructions() {
        let double = |value: f64| u128::from(value.to_bits());
        let high = 7u128 << 64;
        let apply = |instruction: Instruction, size, inputs| instruction.apply(size, inputs);
        assert_eq!(
            apply(
                Instruction::SubtractDouble,
                16,
                [bits(high | double(5.0)), bits(double(1.5)), None]
            ),
            Ok(Value::Bits(high | double(3.5)))
        );
        assert_eq!(
            apply(
                Instruction::MinimumDouble,
                16,
                [bits(double(f64::NAN)), bits(double(2.0)), None]
            ),
            Ok(Value::Bits(double(2.0)))
        );
        assert_eq!(
            apply(
                Instruction::DoubleToInteger,
                8,
                [bits(double(-2.7)), None, None]
            ),
            Ok(Value::Bits(u128::from(u64::MAX - 1)))
        );
        assert_eq!(
            apply(
                Instruction::DoubleToInteger,
                4,
                [bits(double(3e9)), None, None]
            ),
            Ok(Value::Bits(0x8000_0000))
        );
        assert_eq!(
            apply(
                Instruction::FloatToDouble,
                16,
                [bits(high), floats([0.5, 9.0, 0.0, 0.0]), None]
            ),
            Ok(Value::Bits(high | double(0.5)))
        );
        let to_float = apply(
            Instruction::DoubleToFloat,
            16,
            [floats([0.0, 9.0, 0.0, 0.0]), bits(double(0.25)), None],
        )
        .unwrap();
        assert_eq!(lanes(to_float.bits().unwrap())[..2], [0.25, 9.0]);
        assert_eq!(
            apply(
                Instruction::FloatsToDoubles,
                16,
                [floats([1.5, -2.0, 7.0, 7.0]), None, None]
            ),
            Ok(Value::Bits(double(1.5) | double(-2.0) << 64))
        );
        assert_eq!(
            apply(
                Instruction::DoublesToFloats,
                16,
                [bits(double(1.5) | double(-2.0) << 64), None, None]
            ),
            Ok(floats([1.5, -2.0, 0.0, 0.0]).unwrap())
        );
        assert_eq!(
            apply(
                Instruction::DoubleSignMask,
                4,
                [bits(double(1.0) | double(-1.0) << 64), None, None]
            ),
            Ok(Value::Bits(0b10))
        );
        let root = apply(
            Instruction::ReciprocalSquareRootScalar,
            16,
            [
                floats([0.0, 3.0, 0.0, 0.0]),
                floats([4.0, 0.0, 0.0, 0.0]),
                None,
            ],
        )
        .unwrap();
        let rough = rough_reciprocal_square_root(4.0);
        assert_eq!(lanes(root.bits().unwrap())[..2], [rough, 3.0]);
    }

    #[test]
    fn packed_compares_and_the_blend() {
        let apply = |instruction: Instruction| {
            instruction.apply(
                16,
                [
                    floats([1.0, 2.0, f32::NAN, 4.0]),
                    floats([1.0, 1.0, 0.0, 5.0]),
                    None,
                ],
            )
        };
        let masks = |on: [bool; FLOAT_LANES]| Ok(Value::Bits(of_masks(on)));
        assert_eq!(
            apply(Instruction::EqualPacked),
            masks([true, false, false, false])
        );
        assert_eq!(
            apply(Instruction::NotEqualPacked),
            masks([false, true, true, true])
        );
        assert_eq!(
            apply(Instruction::LessEqualPacked),
            masks([true, false, false, true])
        );
        assert_eq!(
            apply(Instruction::NotLessEqualPacked),
            masks([false, true, true, false])
        );
        assert_eq!(
            apply(Instruction::MinimumPacked),
            Ok(floats([1.0, 1.0, 0.0, 4.0]).unwrap())
        );
        assert_eq!(
            apply(Instruction::MaximumPacked),
            Ok(floats([1.0, 2.0, 0.0, 5.0]).unwrap())
        );
        assert_eq!(
            Instruction::Blend.apply(
                16,
                [
                    floats([1.0, 2.0, 3.0, 4.0]),
                    floats([5.0, 6.0, 7.0, 8.0]),
                    floats([-1.0, 1.0, -0.0, 0.0]),
                ]
            ),
            Ok(floats([5.0, 2.0, 7.0, 4.0]).unwrap())
        );
    }

    #[test]
    fn qword_moves_keep_pointers_whole() {
        let pointer = Value::Address(Address {
            region: Region::Heap(1),
            offset: 8,
        });
        let both = Instruction::UnpackLowHalves
            .apply(VECTOR, [Some(pointer), Some(pointer), None])
            .unwrap();
        assert_eq!(both.half(0).unwrap(), pointer);
        assert_eq!(both.half(1).unwrap(), pointer);
        let high = Instruction::UnpackHighHalves
            .apply(VECTOR, [Some(both), Some(Value::Bits(5 << 64)), None])
            .unwrap();
        assert_eq!(high, Value::of_halves(pointer, Value::Bits(5)).unwrap());
        assert!(both.part(4, QWORD).is_err());
        assert!(both.bits().is_err());
    }

    #[test]
    fn integer_lane_instructions() {
        let apply = |instruction: Instruction, size, inputs| instruction.apply(size, inputs);
        let integers = |values: [u32; FLOAT_LANES]| bits(of_integer_lanes(values));
        assert_eq!(
            apply(
                Instruction::AddLanes,
                16,
                [integers([u32::MAX, 1, 2, 3]), integers([2, 1, 1, 1]), None]
            ),
            Ok(integers([1, 2, 3, 4]).unwrap())
        );
        assert_eq!(
            apply(
                Instruction::MultiplyLanes,
                16,
                [
                    integers([0x1_0000, 3, 2, 1]),
                    integers([0x1_0000, 3, 2, 1]),
                    None
                ]
            ),
            Ok(integers([0, 9, 4, 1]).unwrap())
        );
        assert_eq!(
            apply(
                Instruction::MultiplyEvenLanes,
                16,
                [integers([u32::MAX, 9, 3, 9]), integers([2, 9, 5, 9]), None]
            ),
            Ok(Value::Bits(u128::from(u64::from(u32::MAX) * 2) | 15 << 64))
        );
        assert_eq!(
            apply(
                Instruction::InsertLane,
                16,
                [integers([1, 2, 3, 4]), bits(9), bits(2)]
            ),
            Ok(integers([1, 2, 9, 4]).unwrap())
        );
        assert_eq!(
            apply(
                Instruction::ExtractLane,
                4,
                [integers([1, 2, 3, 4]), bits(3), None]
            ),
            Ok(Value::Bits(4))
        );
        let halves = bits(1 | 2 << 64);
        assert_eq!(
            apply(Instruction::ShiftHalvesLeft, 16, [halves, bits(63), None]),
            Ok(Value::Bits(1 << 63))
        );
        assert_eq!(
            apply(Instruction::ShiftHalvesRight, 16, [halves, bits(1), None]),
            Ok(Value::Bits(1 << 64))
        );
        assert_eq!(
            apply(Instruction::ShiftHalvesLeft, 16, [halves, bits(64), None]),
            Ok(Value::Bits(0))
        );
    }

    #[test]
    fn a_byte_shift_by_a_half_keeps_a_pointer_whole() {
        let pointer = Value::Address(Address {
            region: Region::Heap(1),
            offset: 8,
        });
        let vector = Value::of_halves(Value::Bits(2), pointer).unwrap();
        assert_eq!(
            Instruction::ShiftBytesRight.apply(VECTOR, [Some(vector), bits(8), None]),
            Ok(pointer)
        );
        assert_eq!(
            Instruction::ShiftBytesLeft.apply(VECTOR, [Some(vector), bits(8), None]),
            Value::of_halves(Value::Bits(0), Value::Bits(2))
        );
        let by_a_lane = Instruction::ShiftBytesRight
            .apply(VECTOR, [Some(vector), bits(4), None])
            .unwrap();
        assert!(by_a_lane.part(0, QWORD).is_err());
        assert!(
            Instruction::ShiftBytesRight
                .apply(VECTOR, [Some(vector), bits(3), None])
                .is_err()
        );
    }

    /// `FUN_14608c600` at `0x14608ccee` puts its object pointer and two floats in one vector:
    /// `movaps xmm1, [rsp+0x70]` (the pointer stored there), `shufps xmm1, xmm1, 0xd2`,
    /// `movss xmm1, xmm6`, `shufps 0x27`, `movss xmm1, xmm10`, `shufps 0x39`; the pointer's
    /// halves end where they began.
    #[test]
    fn a_lane_shuffle_keeps_the_halves_of_a_pointer() {
        let pointer = Value::Address(Address {
            region: Region::Heap(1),
            offset: 8,
        });
        let (first, second) = (Value::of_float(1.0), Value::of_float(2.0));
        let shuffle = |vector, pick| {
            Instruction::Shuffle
                .apply(VECTOR, [Some(vector), Some(vector), bits(pick)])
                .unwrap()
        };
        let vector = shuffle(pointer, 0xd2);
        assert!(vector.bits().is_err());
        let vector = Value::merged(vector, first, FLOAT_BYTES).unwrap();
        let vector = shuffle(vector, 0x27);
        let vector = Value::merged(vector, second, FLOAT_BYTES).unwrap();
        let vector = shuffle(vector, 0x39);
        assert_eq!(vector.half(0), Ok(pointer));
        assert_eq!(
            vector.half(1).unwrap().bits().map(lanes),
            Ok([1.0, 2.0, 0.0, 0.0])
        );
        assert_eq!(
            Value::merged(pointer, Value::Bits(7), 2),
            Ok(Value::Bits(7))
        );
    }

    #[test]
    fn integer_and_byte_vector_instructions() {
        let apply = |instruction: Instruction, size, inputs| instruction.apply(size, inputs);
        assert_eq!(
            apply(Instruction::AndNot, 16, [bits(0b1100), bits(0b1010), None]),
            Ok(Value::Bits(!0b1100 & 0b1010))
        );
        let greater = apply(
            Instruction::GreaterBytes,
            16,
            [bits(0x01_80), bits(0x00_7f), None],
        );
        // 0x01 > 0x00; 0x80 (-128) is not above 0x7f (127); the zero bytes are equal.
        assert_eq!(greater, Ok(Value::Bits(0xff_00)));
        let lanes_of = |low: u32, next: u32| u128::from(low) | u128::from(next) << 32;
        assert_eq!(
            apply(
                Instruction::ShiftLanesLeft,
                16,
                [bits(lanes_of(0x8000_0001, 1)), bits(1), None]
            ),
            Ok(Value::Bits(lanes_of(2, 2)))
        );
        assert_eq!(
            apply(
                Instruction::ShiftLanesRight,
                16,
                [bits(lanes_of(4, 8)), bits(40), None]
            ),
            Ok(Value::Bits(0))
        );
        assert_eq!(
            apply(Instruction::ShiftBytesLeft, 16, [bits(0xab), bits(2), None]),
            Ok(Value::Bits(0xab_0000))
        );
        assert_eq!(
            apply(Instruction::Not, 1, [bits(0x0f), None, None]),
            Ok(Value::Bits(0xf0))
        );
        assert_eq!(
            apply(Instruction::SignFill, 8, [bits(1 << 63), None, None]),
            Ok(Value::Bits(u64::MAX.into()))
        );
        assert_eq!(
            apply(
                Instruction::SignExtendHalf,
                8,
                [bits(0xffff_fffe), None, None]
            ),
            Ok(Value::Bits(u128::from(-2i64 as u64)))
        );
        // -7 / 2: quotient -3, remainder -1 (rounding to 0).
        let minus_seven = [
            bits(u128::from(-7i64 as u64)),
            bits(2),
            bits(u64::MAX.into()),
        ];
        assert_eq!(
            apply(Instruction::DivideSigned, 8, minus_seven),
            Ok(Value::Bits(u128::from(-3i64 as u64)))
        );
        assert_eq!(
            apply(Instruction::DivideSignedRemainder, 8, minus_seven),
            Ok(Value::Bits(u64::MAX.into()))
        );
        assert_eq!(
            apply(Instruction::DivideSigned, 8, [bits(1), bits(0), bits(0)]),
            Err(MachineError::Undefined(Instruction::DivideSigned))
        );
        let high_and_low = [bits(5), bits(4), bits(1)];
        assert_eq!(
            apply(Instruction::Divide, 8, high_and_low),
            Ok(Value::Bits(1 << 62 | 1))
        );
        assert_eq!(
            apply(Instruction::DivideRemainder, 8, high_and_low),
            Ok(Value::Bits(1))
        );
        assert_eq!(
            apply(Instruction::Divide, 4, [bits(0), bits(1), bits(1)]),
            Err(MachineError::Undefined(Instruction::Divide))
        );
        assert_eq!(
            apply(
                Instruction::HighestBit,
                8,
                [bits(0x0fff_ffff_ffff_ffff), None, None]
            ),
            Ok(Value::Bits(59))
        );
        assert_eq!(
            apply(Instruction::LowestBit, 4, [bits(0b1000), None, None]),
            Ok(Value::Bits(3))
        );
        assert_eq!(
            apply(Instruction::LowestBit, 4, [bits(0), None, None]),
            Err(MachineError::Undefined(Instruction::LowestBit))
        );
        let equal = apply(
            Instruction::EqualBytes,
            16,
            [bits(0x0102), bits(0x0302), None],
        );
        assert_eq!(equal, Ok(Value::Bits(!0xff00)));
        assert_eq!(
            apply(Instruction::ByteSignMask, 4, [equal.ok(), None, None]),
            Ok(Value::Bits(0xfffd))
        );
        assert_eq!(
            apply(
                Instruction::UnpackLowBytes,
                16,
                [bits(0x2211), bits(0xbbaa), None]
            ),
            Ok(Value::Bits(0xbb22_aa11))
        );
        assert_eq!(
            apply(
                Instruction::UnpackLowWords,
                16,
                [bits(0x2211), bits(0xbbaa), None]
            ),
            Ok(Value::Bits(0xbbaa_2211))
        );
        assert_eq!(
            apply(
                Instruction::UnpackLowHalves,
                16,
                [bits(1 | 5 << 64), bits(2), None]
            ),
            Ok(Value::Bits(1 | 2 << 64))
        );
        assert_eq!(
            apply(
                Instruction::UnpackHighHalves,
                16,
                [bits(5 << 64), bits(6 << 64), None]
            ),
            Ok(Value::Bits(5 | 6 << 64))
        );
        assert_eq!(
            apply(
                Instruction::MoveLowToHigh,
                16,
                [bits(1 | 5 << 64), bits(2), None]
            ),
            Ok(Value::Bits(1 | 2 << 64))
        );
        assert_eq!(
            apply(
                Instruction::ShuffleIntegers,
                16,
                [bits(0x4433_2211), bits(0), None]
            ),
            Ok(Value::Bits(0x4433_2211_4433_2211_4433_2211_4433_2211))
        );
        assert_eq!(
            apply(
                Instruction::AddHalves,
                16,
                [bits(u64::MAX.into()), bits(1 | 1 << 64), None]
            ),
            Ok(Value::Bits(1 << 64))
        );
    }

    #[test]
    fn flags_give_each_condition() {
        let less = flags_of(FlagKind::Cmp, Value::Bits(1), Value::Bits(2), 4).unwrap();
        assert!(
            less.holds(Condition::B).unwrap()
                && less.holds(Condition::L).unwrap()
                && !less.holds(Condition::E).unwrap()
        );
        let negative =
            flags_of(FlagKind::Cmp, Value::Bits(0xffff_ffff), Value::Bits(1), 4).unwrap();
        assert!(negative.holds(Condition::L).unwrap() && negative.holds(Condition::A).unwrap());
        let float = flags_of(
            FlagKind::Comiss,
            Value::of_float(1.0),
            Value::of_float(2.0),
            4,
        )
        .unwrap();
        assert!(float.holds(Condition::B).unwrap() && float.holds(Condition::Np).unwrap());
        let not_a_number = flags_of(
            FlagKind::Ucomiss,
            Value::of_float(f32::NAN),
            Value::of_float(2.0),
            4,
        )
        .unwrap();
        assert!(not_a_number.holds(Condition::P).unwrap());
        let double = |value: f64| Value::Bits(u128::from(value.to_bits()));
        let above = flags_of(FlagKind::Comisd, double(3.5), double(2.0), 16).unwrap();
        assert!(above.holds(Condition::A).unwrap() && !above.holds(Condition::Be).unwrap());
        let not_a_double = flags_of(FlagKind::Ucomisd, double(f64::NAN), double(2.0), 16).unwrap();
        assert!(not_a_double.holds(Condition::P).unwrap());
        let bit = flags_of(FlagKind::Bit, Value::Bits(0b100), Value::Bits(34), 4).unwrap();
        assert!(bit.holds(Condition::B).unwrap());
        let pointer = Value::Address(Address {
            region: Region::Program,
            offset: 0x1_4000_0000,
        });
        assert!(
            flags_of(FlagKind::Test, pointer, pointer, 8)
                .unwrap()
                .holds(Condition::Ne)
                .unwrap()
        );
        assert!(
            flags_of(FlagKind::Cmp, pointer, Value::Bits(0), 8)
                .unwrap()
                .holds(Condition::A)
                .unwrap()
        );
        let stepped = flags_of(FlagKind::Cmp, pointer, Value::Bits(4), 8).unwrap();
        assert!(stepped.holds(Condition::Ne).unwrap());
        assert!(stepped.holds(Condition::A).is_err());
        let elsewhere = Value::Address(Address {
            region: Region::Heap(0),
            offset: 0x1_4000_0000,
        });
        let apart = flags_of(FlagKind::Cmp, pointer, elsewhere, 8).unwrap();
        assert!(apart.holds(Condition::Ne).unwrap());
        // Two regions have an order: one of the two addresses is below the other.
        let back = flags_of(FlagKind::Cmp, elsewhere, pointer, 8).unwrap();
        assert_ne!(
            apart.holds(Condition::B).unwrap(),
            back.holds(Condition::B).unwrap()
        );
        // The result of a sum on a pointer: not 0, and not negative.
        let result = Flags::of_value(pointer, 8).unwrap();
        assert!(result.holds(Condition::Ne).unwrap() && result.holds(Condition::Ns).unwrap());
    }
}
