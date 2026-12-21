// SPDX-License-Identifier: AGPL-3.0-or-later
//! The values the script's functions compute, the flags, and the instructions of
//! [`nw_content::player_script::Node::Op`].

use nw_content::player_script::{Condition, FlagKind, TextId};

use super::MachineError;

/// An object of the host (the script template, the script data, the context, ...).
pub type ObjectId = u32;

/// The widest value: a vector register.
pub const VECTOR: u32 = 16;
const BITS_PER_BYTE: u32 = 8;
const FLOAT_LANES: usize = 4;
const FLOAT_BYTES: u32 = 4;
const SIGN_BIT_32: u32 = 31;

/// Where an address points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Code {
    /// A function of the program, by address.
    Function(u64),
    /// An imported function, by its text (`dll!function`).
    Import(TextId),
}

/// The flags an instruction left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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
}

impl Flags {
    /// Whether `condition` holds.
    #[must_use]
    pub const fn holds(self, condition: Condition) -> bool {
        match condition {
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
        }
    }

    /// The zero, sign and parity flags of `result` of `size` bytes; no carry, no overflow.
    #[must_use]
    pub fn of_result(result: u128, size: u32) -> Self {
        let result = result & mask(size);
        Self {
            zero: result == 0,
            sign: top_bit(result, size),
            carry: false,
            overflow: false,
            parity: (result & 0xff).count_ones().is_multiple_of(2),
        }
    }
}

/// A value: bits, an address, code, flags, or a value the function only keeps for its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
}

impl Value {
    /// The bits of the value.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] for an address, code, flags or a kept value.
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

    /// The low float of the value.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::NotBits`] when the value holds no bits.
    pub fn float(self) -> Result<f32, MachineError> {
        Ok(lane(self.bits()?, 0))
    }

    /// A float as a value.
    #[must_use]
    pub fn of_float(value: f32) -> Self {
        Self::Bits(u128::from(value.to_bits()))
    }

    /// `size` bytes of the value from byte `offset`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError::PartOfAddress`] for bytes of an address other than all eight.
    pub fn part(self, offset: i64, size: u32) -> Result<Self, MachineError> {
        match self {
            Self::Bits(bits) => {
                let shift = u32::try_from(offset).map_err(|_| MachineError::Offset(offset))?
                    * BITS_PER_BYTE;
                Ok(Self::Bits(
                    bits.checked_shr(shift).unwrap_or(0) & mask(size),
                ))
            }
            whole @ (Self::Address(_) | Self::Code(_) | Self::Kept)
                if offset == 0 && size >= QWORD =>
            {
                Ok(whole)
            }
            other => Err(MachineError::PartOfAddress(other)),
        }
    }
}

/// The size of an address.
pub const QWORD: u32 = 8;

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
    match kind {
        FlagKind::Cmp => compare(first, second, size),
        FlagKind::Test => match (first, second) {
            (Value::Bits(first), Value::Bits(second)) => Ok(Flags::of_result(first & second, size)),
            // An address is never 0 and lies in the low half.
            (Value::Address(_) | Value::Code(_), same) if same == first => Ok(Flags::default()),
            _ => Err(MachineError::Compare(first, second)),
        },
        FlagKind::Comiss | FlagKind::Ucomiss => {
            let (first, second) = (first.float()?, second.float()?);
            let unordered = first.is_nan() || second.is_nan();
            Ok(Flags {
                zero: unordered || first == second,
                sign: false,
                carry: unordered || first < second,
                overflow: false,
                parity: unordered,
            })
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
        (Value::Code(first), Value::Code(second)) => {
            let zero = first == second;
            return Ok(Flags {
                zero,
                ..Flags::default()
            });
        }
        _ => return Err(MachineError::Compare(first, second)),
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
    /// Four floats 1 / sqrt(a).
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
}

impl Instruction {
    /// The instruction of a mnemonic of the table.
    #[must_use]
    pub fn of_mnemonic(mnemonic: &str) -> Option<Self> {
        Some(match mnemonic {
            "add" => Self::Add,
            "sub" => Self::Sub,
            "sbb" => Self::SubtractBorrow,
            "or" => Self::Or,
            "and" | "andps" => Self::And,
            "xor" | "xorps" => Self::Xor,
            "inc" => Self::Increment,
            "dec" => Self::Decrement,
            "neg" => Self::Negate,
            "shl" => Self::ShiftLeft,
            "shr" => Self::ShiftRight,
            "sar" => Self::ShiftRightSigned,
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
            "unpcklps" => Self::UnpackLow,
            "shufps" => Self::Shuffle,
            "psrldq" => Self::ShiftBytesRight,
            _ => return None,
        })
    }

    /// The result of `size` bytes from `inputs`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when an input is missing or of the wrong kind.
    pub fn apply(self, size: u32, inputs: [Option<Value>; 3]) -> Result<Value, MachineError> {
        let input = |number: usize| inputs[number].ok_or(MachineError::MissingInput(self, number));
        let bits = |number: usize| input(number)?.bits();
        // Address arithmetic: an address plus or minus a number stays an address; the
        // difference of two addresses of one region is a number.
        if matches!(self, Self::Add | Self::Sub) {
            match (input(0)?, input(1)?) {
                (Value::Address(first), Value::Address(second))
                    if self == Self::Sub && first.region == second.region =>
                {
                    return Ok(Value::Bits(
                        first.offset.wrapping_sub(second.offset) as u128 & mask(size),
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
        let shift_count = |number: usize| -> Result<u32, MachineError> {
            let wide = size >= QWORD;
            Ok((bits(number)? as u32) & if wide { 0x3f } else { 0x1f })
        };
        let width = size * BITS_PER_BYTE;
        let result = match self {
            Self::Add => bits(0)?.wrapping_add(bits(1)?),
            Self::Sub => bits(0)?.wrapping_sub(bits(1)?),
            Self::SubtractBorrow => bits(0)?.wrapping_sub(bits(1)?).wrapping_sub(bits(2)? & 1),
            Self::Or => bits(0)? | bits(1)?,
            Self::And => bits(0)? & bits(1)?,
            Self::Xor => bits(0)? ^ bits(1)?,
            Self::Increment => bits(0)?.wrapping_add(1),
            Self::Decrement => bits(0)?.wrapping_sub(1),
            Self::Negate => 0u128.wrapping_sub(bits(0)?),
            Self::ShiftLeft => (bits(0)? & mask(size)) << shift_count(1)?,
            Self::ShiftRight => (bits(0)? & mask(size)) >> shift_count(1)?,
            Self::ShiftRightSigned => (signed(bits(0)?, size) >> shift_count(1)?) as u128,
            Self::MultiplySigned => {
                let (first, second) = if inputs[2].is_some() { (1, 2) } else { (0, 1) };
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
                of_lanes(lanes(bits(0)?).map(|value| value.sqrt().recip()))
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
            Self::FloatToInteger => float_to_integer(lane(bits(0)?, 0), size),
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
        };
        Ok(Value::Bits(result & mask(size)))
    }
}

/// The integer of a float, truncated; out of range gives the "integer indefinite" (the lowest
/// value of the size), as the processor does.
fn float_to_integer(value: f32, size: u32) -> u128 {
    let width = size.clamp(1, QWORD) * BITS_PER_BYTE;
    let limit = 2f64.powi(i32::try_from(width).unwrap_or(64) - 1);
    let truncated = f64::from(value).trunc();
    if truncated.is_nan() || truncated >= limit || truncated < -limit {
        1u128 << (width - 1)
    } else {
        truncated as i64 as u128 & mask(size)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
                .apply(4, [bits(5), bits(2), bits(1)])
                .unwrap(),
            Value::Bits(2)
        );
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
    }

    #[test]
    fn float_instructions_work_per_lane() {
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
    }

    #[test]
    fn flags_give_each_condition() {
        let less = flags_of(FlagKind::Cmp, Value::Bits(1), Value::Bits(2), 4).unwrap();
        assert!(less.holds(Condition::B) && less.holds(Condition::L) && !less.holds(Condition::E));
        let negative =
            flags_of(FlagKind::Cmp, Value::Bits(0xffff_ffff), Value::Bits(1), 4).unwrap();
        assert!(negative.holds(Condition::L) && negative.holds(Condition::A));
        let float = flags_of(
            FlagKind::Comiss,
            Value::of_float(1.0),
            Value::of_float(2.0),
            4,
        )
        .unwrap();
        assert!(float.holds(Condition::B) && float.holds(Condition::Np));
        let not_a_number = flags_of(
            FlagKind::Ucomiss,
            Value::of_float(f32::NAN),
            Value::of_float(2.0),
            4,
        )
        .unwrap();
        assert!(not_a_number.holds(Condition::P));
        let bit = flags_of(FlagKind::Bit, Value::Bits(0b100), Value::Bits(34), 4).unwrap();
        assert!(bit.holds(Condition::B));
        let pointer = Value::Address(Address {
            region: Region::Program,
            offset: 0x1_4000_0000,
        });
        assert!(
            flags_of(FlagKind::Test, pointer, pointer, 8)
                .unwrap()
                .holds(Condition::Ne)
        );
        assert!(
            flags_of(FlagKind::Cmp, pointer, Value::Bits(0), 8)
                .unwrap()
                .holds(Condition::A)
        );
        assert!(flags_of(FlagKind::Cmp, pointer, Value::Bits(4), 8).is_err());
    }
}
