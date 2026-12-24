// SPDX-License-Identifier: AGPL-3.0-or-later
//! The library code the script's functions call that the table does not hold: functions of the
//! C runtime and of the engine's core (its environment of named variables, its allocators, its
//! spin lock) that the machine runs itself. Each one does what the client's code at its address
//! does; the proof is named at each.
//!
//! The engine's environment holds its variables by name CRC: the code gets the environment
//! object ([`ENVIRONMENT`]) and finds a variable through its table ([`FIND_VARIABLE`]), or adds
//! one ([`ADD_VARIABLE`]); it keeps the variable's holder. An allocator is a variable: the code
//! calls the allocator in its holder through its table. The machine's environment holds the
//! allocators the code asks for ([`ALLOCATOR_NAMES`]) and the variables the code adds; their
//! memory is the machine's heap.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::MachineError;
use super::machine::{Arguments, Host, Machine, Returned};
use super::value::{Address, Code, DWORD, QWORD, Region, Value};

/// `atexit` (`0x147aa7ebc`, the C runtime's): registers a function to run when the program
/// ends. The machine keeps the list; the server never ends a template's program.
const AT_EXIT: u64 = 0x1_47aa_7ebc;
/// The CRC-32 of a C string with `A` to `Z` made lowercase (`FUN_1413f9730`; table
/// `DAT_147fe7770`): the engine's name CRC. Gives 0 for no string.
const NAME_CRC: u64 = 0x1_413f_9730;
/// The environment object (`FUN_141400bf0`): (); made the first time (it keeps it in
/// `DAT_14a3104d8`), with its table `PTR_147fef498`, its lock at [`ENVIRONMENT_LOCK`] and its
/// allocator, the program's `DAT_149e8c168`, at [`ENVIRONMENT_ALLOCATOR`].
const ENVIRONMENT: u64 = 0x1_4140_0bf0;
/// Entry 0x40 of the environment's table (`FUN_141414b80`): (environment, out, name CRC);
/// writes the kind of answer (a dword) and the variable's holder at `out` and gives `out`.
const FIND_VARIABLE: u64 = 0x1_4141_4b80;
const FIND_VARIABLE_ENTRY: i64 = 0x40;
/// Entry 0x30 of the environment's table (`FUN_1413784a0`): (environment, out, name CRC, size,
/// alignment, lock out); a variable it has is found as by [`FIND_VARIABLE`]; else it allocates
/// a holder of `size` bytes, adds it, and writes [`VARIABLE_ADDED`] and the holder at `out`.
/// With a lock out it keeps the environment's lock held and writes the lock there (the caller
/// sets up the holder, then drops the lock); else it drops the lock.
const ADD_VARIABLE: u64 = 0x1_4137_84a0;
const ADD_VARIABLE_ENTRY: i64 = 0x30;
/// Entry 0x58 of the environment's table (`FUN_140ecc450`): (environment); gives its allocator.
const ALLOCATOR_OF: u64 = 0x1_40ec_c450;
const ALLOCATOR_OF_ENTRY: i64 = 0x58;
/// The environment's lock: the owner thread's id (a dword), the count of its holds (a dword) and
/// a slim reader/writer lock.
const ENVIRONMENT_LOCK: i64 = 0xa0;
const LOCK_SLIM: i64 = 8;
const ENVIRONMENT_ALLOCATOR: i64 = 0xc0;
/// The program's allocator the environment allocates with (`DAT_149e8c168`).
const PROGRAM_ALLOCATOR: i64 = 0x1_49e8_c168;
/// The kinds of answer of [`FIND_VARIABLE`] and [`ADD_VARIABLE`] (the callers test for each).
const VARIABLE_ADDED: u128 = 0;
const VARIABLE_FOUND: u128 = 2;
const VARIABLE_NOT_FOUND: u128 = 3;
/// The engine's recursive spin lock (`FUN_1402b2820`): (lock); the lock is the owner thread's
/// id (a dword) and the count of its holds (a dword). Its release is inlined at each caller.
const SPIN_LOCK: u64 = 0x1_402b_2820;
const LOCK_COUNT: i64 = 4;
/// Drops a hold of a variable holder (`FUN_14029b470`): (the place of the holder, or of 0).
const RELEASE_VARIABLE: u64 = 0x1_4029_b470;
/// The system allocator's allocate (`FUN_141499390`): (the allocation's name, size, alignment,
/// flags); finds `SystemAllocator` and calls entry 1 of its table.
const SYSTEM_ALLOCATE: u64 = 0x1_4149_9390;
/// The system allocator's free (`FUN_14149ccc0`): (_, address, size, alignment); finds
/// `SystemAllocator` and calls entry 2 of its table.
const SYSTEM_FREE: u64 = 0x1_4149_ccc0;
/// The system allocator's resize (`FUN_1414b47c0`): (_, address, size); finds
/// `SystemAllocator` and calls entry 3 of its table, which gives the size the block has after
/// it. The machine's heap never grows a block in place: it gives 0, and each caller takes its
/// other path (allocate a new block, copy, free the old one).
const SYSTEM_RESIZE: u64 = 0x1_414b_47c0;
const NOT_RESIZED: u128 = 0;
/// The C++ `operator new` (`FUN_147aa7c50`: `malloc` until it gets memory): (size).
const OPERATOR_NEW: u64 = 0x1_47aa_7c50;

/// The C runtime's sine and cosine of a single (`0x147aa8320`, in the C runtime's code by
/// `atexit` and `operator new`; `FUN_1413e7c20` and `FUN_1413e8150` make a rotation of an angle
/// with it): (x in the low single of xmm0); gives sin x in the low single of xmm0 and cos x in
/// the next (Observed: a small x gives x and `1 - x * x * c`, a larger one goes to the vector
/// sine `0x147aa9100`, or `0x147aa9a40` on a processor with AVX, of lanes x and x + pi / 2).
/// The machine gives sin x and cos x of the double rounded to a single: Inferred to be the
/// client's results, as the vector sine is not read; the callers take the two low singles, and
/// the machine's upper singles are 0.
const SINE_COSINE: u64 = 0x1_47aa_8320;
/// The imported functions the code calls (`dll!function`, as the table names them).
const INITIALIZE_LOCK: &str = "KERNEL32.dll!InitializeSRWLock";
const ACQUIRE_LOCK: &str = "KERNEL32.dll!AcquireSRWLockExclusive";
const RELEASE_LOCK: &str = "KERNEL32.dll!ReleaseSRWLockExclusive";
const WAKE_ALL: &str = "KERNEL32.dll!WakeAllConditionVariable";
const ALIGNED_ALLOCATE: &str = "api-ms-win-crt-heap-l1-1-0.dll!_aligned_malloc";
const FREE: &str = "api-ms-win-crt-heap-l1-1-0.dll!free";
const ALIGNED_FREE: &str = "api-ms-win-crt-heap-l1-1-0.dll!_aligned_free";
/// `std::type_info::compare`: a `std::function` asks it for the type of what it holds.
const COMPARE_TYPES: &str = "VCRUNTIME140.dll!__std_type_info_compare";
/// The decorated name in a type's data.
const TYPE_NAME: i64 = 0x8;
const COMPARE_CASELESS: &str = "api-ms-win-crt-string-l1-1-0.dll!_stricmp";
const TO_UPPER: &str = "api-ms-win-crt-string-l1-1-0.dll!toupper";
const TO_LOWER: &str = "api-ms-win-crt-string-l1-1-0.dll!tolower";
/// The characters whose case every locale of the C runtime gives the same: ASCII.
const LAST_ASCII: u32 = 0x7f;
const INVALID_PARAMETER: &str =
    "api-ms-win-crt-runtime-l1-1-0.dll!_invalid_parameter_noinfo_noreturn";
const REPORT_FAILURE: &str = "api-ms-win-crt-runtime-l1-1-0.dll!_invoke_watson";
const LENGTH_ERROR: &str = "MSVCP140.dll!?_Xlength_error@std@@YAXPEBD@Z";
const MEMORY_SET: &str = "VCRUNTIME140.dll!memset";
const MEMORY_COPY: &str = "VCRUNTIME140.dll!memcpy";
const MEMORY_MOVE: &str = "VCRUNTIME140.dll!memmove";
/// `ntohs`, export 15 of `WS2_32.dll` (the program imports it by number): a 16-bit integer of
/// the network's byte order (big-endian) in the order of the processor (little-endian).
const NETWORK_TO_HOST_SHORT: &str = "WS2_32.dll!#15";
/// `ntohl`, export 14 of `WS2_32.dll`: the same for a 32-bit integer.
const NETWORK_TO_HOST_LONG: &str = "WS2_32.dll!#14";
/// The runtime's float functions the script calls: the arc cosine, the common logarithm, the
/// natural logarithm, the sine and the cosine of a single, and the nearest whole double (halves
/// away from 0).
const ARC_COSINE: &str = "api-ms-win-crt-math-l1-1-0.dll!acosf";
const COMMON_LOGARITHM: &str = "api-ms-win-crt-math-l1-1-0.dll!log10f";
const LOGARITHM: &str = "api-ms-win-crt-math-l1-1-0.dll!logf";
const SINE: &str = "api-ms-win-crt-math-l1-1-0.dll!sinf";
const COSINE: &str = "api-ms-win-crt-math-l1-1-0.dll!cosf";
const ROUND: &str = "api-ms-win-crt-math-l1-1-0.dll!round";
/// Its float functions of two singles: the angle of (y, x), the rest of x / y with the sign of
/// x, and x to the power y.
const ARC_TANGENT_OF_TWO: &str = "api-ms-win-crt-math-l1-1-0.dll!atan2f";
const FLOAT_REST: &str = "api-ms-win-crt-math-l1-1-0.dll!fmodf";
const POWER: &str = "api-ms-win-crt-math-l1-1-0.dll!powf";
/// A slim reader/writer lock: a pointer-size word, 0 when free.
const LOCK_FREE: u128 = 0;
const LOCK_HELD: u128 = 1;

/// The allocators of the environment, by name (the names the code asks for).
const ALLOCATOR_NAMES: [&str; 2] = ["SlayerScriptAllocator", "SystemAllocator"];
/// The fields of a variable holder (the hold drop `FUN_14029b470`, and each caller): its name
/// CRC, its holds, its lock, and its value (the allocator object, in place).
const HOLDER_CRC: i64 = 0x14;
const HOLDER_HOLDS: i64 = 0x20;
const HOLDER_LOCK: i64 = 0x24;
const HOLDER_VALUE: i64 = 0x30;
/// The environment's own hold on each variable it has.
const ENVIRONMENT_HOLD: u128 = 1;
/// The entries of an allocator's table (`AZ::IAllocatorAllocate`) the code calls: allocate
/// (self, size, alignment, flags, name, file, line, ...) and free (self, address, size,
/// alignment).
const ALLOCATE_ENTRY: i64 = 8;
const FREE_ENTRY: i64 = 0x10;

/// The hash of a 64-bit number that a hash table takes for a pointer key (`FUN_1414a1220`): the
/// two halves of its product with [`HASH_FACTOR`], added.
const HASH_NUMBER: u64 = 0x1_414a_1220;
const HASH_FACTOR: u64 = 0xde5f_b9d2_6304_58e9;

/// A library function of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Library {
    /// [`AT_EXIT`].
    AtExit,
    /// [`NAME_CRC`].
    NameCrc,
    /// [`ENVIRONMENT`].
    Environment,
    /// [`FIND_VARIABLE`].
    FindVariable,
    /// [`ADD_VARIABLE`].
    AddVariable,
    /// [`ALLOCATOR_OF`].
    AllocatorOf,
    /// [`SPIN_LOCK`].
    SpinLock,
    /// [`RELEASE_VARIABLE`].
    ReleaseVariable,
    /// [`SYSTEM_ALLOCATE`].
    SystemAllocate,
    /// [`SYSTEM_FREE`].
    SystemFree,
    /// [`SYSTEM_RESIZE`].
    SystemResize,
    /// [`OPERATOR_NEW`].
    OperatorNew,
    /// An allocator's allocate ([`ALLOCATE_ENTRY`]).
    Allocate,
    /// An allocator's free ([`FREE_ENTRY`]).
    Free,
    /// [`INITIALIZE_LOCK`]: (lock).
    InitializeLock,
    /// [`ACQUIRE_LOCK`]: (lock); the machine runs one thread, so a held lock is never freed.
    AcquireLock,
    /// [`RELEASE_LOCK`]: (lock).
    ReleaseLock,
    /// [`WAKE_ALL`]: (condition variable); the machine runs one thread, so no thread waits on
    /// it.
    WakeAll,
    /// [`ALIGNED_ALLOCATE`]: (size, alignment).
    AlignedAllocate,
    /// [`FREE`] and [`ALIGNED_FREE`]: (address, or 0 for none).
    RuntimeFree,
    /// [`COMPARE_TYPES`]: (first, second); the difference of the first bytes of their names that
    /// differ, as an int.
    CompareTypes,
    /// [`COMPARE_CASELESS`]: (first, second); the difference of the first bytes that differ
    /// with `A` to `Z` made lowercase, as an int.
    CompareCaseless,
    /// [`TO_UPPER`]: (character); `a` to `z` made uppercase.
    ToUpper,
    /// [`TO_LOWER`]: (character); `A` to `Z` made lowercase.
    ToLower,
    /// [`INVALID_PARAMETER`]: the C runtime's report of a bad argument; it ends the program.
    InvalidParameter,
    /// [`REPORT_FAILURE`]: the C runtime's report of a failed check; it ends the program.
    ReportFailure,
    /// [`LENGTH_ERROR`]: throws `std::length_error` (a container grown past its most); the
    /// code catches it nowhere, so it ends the program.
    LengthError,
    /// [`MEMORY_SET`]: (target, byte, count); gives the target.
    MemorySet,
    /// [`MEMORY_COPY`] and [`MEMORY_MOVE`]: (target, source, count); gives the target.
    MemoryCopy,
    /// [`SINE_COSINE`]: (x, a float argument); gives sin x and cos x.
    SineCosine,
    /// [`ARC_COSINE`], [`COMMON_LOGARITHM`], [`LOGARITHM`], [`SINE`] and [`COSINE`]: (x, a float
    /// argument).
    OfSingle(OfSingle),
    /// [`ARC_TANGENT_OF_TWO`], [`FLOAT_REST`] and [`POWER`]: (two float arguments).
    OfTwoSingles(OfTwoSingles),
    /// [`ROUND`]: (x, a double argument).
    Round,
    /// [`NETWORK_TO_HOST_SHORT`]: (a 16-bit integer); its two bytes swapped.
    NetworkToHostShort,
    /// [`NETWORK_TO_HOST_LONG`]: (a 32-bit integer); its four bytes in reverse order.
    NetworkToHostLong,
    /// [`HASH_NUMBER`]: (number or pointer).
    HashNumber,
}

/// A runtime function of one single.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OfSingle {
    /// [`ARC_COSINE`].
    ArcCosine,
    /// [`COMMON_LOGARITHM`].
    CommonLogarithm,
    /// [`LOGARITHM`].
    Logarithm,
    /// [`SINE`].
    Sine,
    /// [`COSINE`].
    Cosine,
}

impl OfSingle {
    fn of(self, x: f32) -> f32 {
        match self {
            Self::ArcCosine => x.acos(),
            Self::CommonLogarithm => x.log10(),
            Self::Logarithm => x.ln(),
            Self::Sine => x.sin(),
            Self::Cosine => x.cos(),
        }
    }
}

/// A runtime function of two singles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OfTwoSingles {
    /// [`ARC_TANGENT_OF_TWO`].
    Angle,
    /// [`FLOAT_REST`].
    Rest,
    /// [`POWER`].
    Power,
}

impl OfTwoSingles {
    fn of(self, x: f32, y: f32) -> f32 {
        match self {
            Self::Angle => x.atan2(y),
            Self::Rest => x % y,
            Self::Power => x.powf(y),
        }
    }
}

/// The hash [`HASH_NUMBER`] gives `number`.
const fn hash_number(number: u64) -> u64 {
    let product = number as u128 * HASH_FACTOR as u128;
    (product as u64).wrapping_add((product >> u64::BITS) as u64)
}

/// A number for `address`, one per place: the client's own pointers differ from run to run, so
/// its code depends on no more of them.
fn number_of(address: Address) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    address.hash(&mut hasher);
    hasher.finish()
}

/// The environment: its object, made the first time the code asks for it, and its variables,
/// by name CRC: the holder of each.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Environment {
    object: Option<Address>,
    holders: BTreeMap<u32, Address>,
}

impl Library {
    /// The integer arguments the function reads (as its address's doc gives them): the
    /// argument registers past them hold nothing it takes.
    #[must_use]
    pub const fn integer_arguments(self) -> u8 {
        match self {
            Self::Environment
            | Self::InvalidParameter
            | Self::ReportFailure
            | Self::SineCosine
            | Self::OfSingle(_)
            | Self::OfTwoSingles(_)
            | Self::Round => 0,
            Self::AtExit
            | Self::NameCrc
            | Self::AllocatorOf
            | Self::SpinLock
            | Self::ReleaseVariable
            | Self::OperatorNew
            | Self::RuntimeFree
            | Self::InitializeLock
            | Self::AcquireLock
            | Self::ReleaseLock
            | Self::WakeAll
            | Self::LengthError
            | Self::ToUpper
            | Self::ToLower
            | Self::NetworkToHostShort
            | Self::NetworkToHostLong
            | Self::HashNumber => 1,
            Self::AlignedAllocate | Self::CompareCaseless | Self::CompareTypes => 2,
            Self::FindVariable | Self::SystemResize | Self::MemorySet | Self::MemoryCopy => 3,
            Self::AddVariable
            | Self::SystemAllocate
            | Self::SystemFree
            | Self::Allocate
            | Self::Free => 4,
        }
    }

    /// The library functions the compiler copies into each module: a copy has the same code
    /// but for the place of a count of its own (the module's count of the holds it drops, as
    /// in `FUN_140ff7980` and `FUN_140ff3a20`), which the machine does not keep. A call of a
    /// copy is a call of the function.
    pub const COPIED: [u64; 1] = [RELEASE_VARIABLE];

    /// The library function at `address` of the program.
    #[must_use]
    pub const fn at(address: u64) -> Option<Self> {
        Some(match address {
            AT_EXIT => Self::AtExit,
            NAME_CRC => Self::NameCrc,
            ENVIRONMENT => Self::Environment,
            FIND_VARIABLE => Self::FindVariable,
            ADD_VARIABLE => Self::AddVariable,
            ALLOCATOR_OF => Self::AllocatorOf,
            SPIN_LOCK => Self::SpinLock,
            RELEASE_VARIABLE => Self::ReleaseVariable,
            SYSTEM_ALLOCATE => Self::SystemAllocate,
            SYSTEM_FREE => Self::SystemFree,
            SYSTEM_RESIZE => Self::SystemResize,
            OPERATOR_NEW => Self::OperatorNew,
            SINE_COSINE => Self::SineCosine,
            HASH_NUMBER => Self::HashNumber,
            _ => return None,
        })
    }

    /// The imported function `name` (`dll!function`).
    #[must_use]
    pub fn import(name: &str) -> Option<Self> {
        Some(match name {
            INITIALIZE_LOCK => Self::InitializeLock,
            ACQUIRE_LOCK => Self::AcquireLock,
            RELEASE_LOCK => Self::ReleaseLock,
            WAKE_ALL => Self::WakeAll,
            ALIGNED_ALLOCATE => Self::AlignedAllocate,
            FREE | ALIGNED_FREE => Self::RuntimeFree,
            COMPARE_TYPES => Self::CompareTypes,
            COMPARE_CASELESS => Self::CompareCaseless,
            TO_UPPER => Self::ToUpper,
            TO_LOWER => Self::ToLower,
            INVALID_PARAMETER => Self::InvalidParameter,
            REPORT_FAILURE => Self::ReportFailure,
            LENGTH_ERROR => Self::LengthError,
            MEMORY_SET => Self::MemorySet,
            MEMORY_COPY | MEMORY_MOVE => Self::MemoryCopy,
            ARC_COSINE => Self::OfSingle(OfSingle::ArcCosine),
            COMMON_LOGARITHM => Self::OfSingle(OfSingle::CommonLogarithm),
            LOGARITHM => Self::OfSingle(OfSingle::Logarithm),
            SINE => Self::OfSingle(OfSingle::Sine),
            COSINE => Self::OfSingle(OfSingle::Cosine),
            ROUND => Self::Round,
            ARC_TANGENT_OF_TWO => Self::OfTwoSingles(OfTwoSingles::Angle),
            FLOAT_REST => Self::OfTwoSingles(OfTwoSingles::Rest),
            POWER => Self::OfTwoSingles(OfTwoSingles::Power),
            NETWORK_TO_HOST_SHORT => Self::NetworkToHostShort,
            NETWORK_TO_HOST_LONG => Self::NetworkToHostLong,
            _ => return None,
        })
    }

    /// Runs the function with `arguments` on `machine`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the arguments are not what the function takes.
    pub fn run<H: Host>(
        self,
        machine: &mut Machine<'_, H>,
        arguments: &Arguments,
    ) -> Result<Returned, MachineError> {
        let argument = |number: usize| arguments.integers[number];
        let done = Returned::integer(Value::Bits(0));
        match self {
            Self::AtExit => {
                machine.exit_functions.push(argument(0));
                Ok(done)
            }
            Self::HashNumber => {
                let number = match argument(0) {
                    Value::Address(address) => number_of(address),
                    other => other.bits()? as u64,
                };
                Ok(Returned::integer(Value::Bits(u128::from(hash_number(
                    number,
                )))))
            }
            Self::NameCrc => {
                if argument(0) == Value::Bits(0) {
                    return Ok(done);
                }
                let name = machine.c_string(argument(0).memory()?)?;
                Ok(Returned::integer(Value::Bits(u128::from(name_crc(&name)))))
            }
            Self::Environment => Ok(Returned::integer(Value::Address(environment(machine)?))),
            Self::FindVariable => {
                let out = argument(1).memory()?;
                let answer = match holder(machine, name(argument(2))?)? {
                    Some(holder) => (VARIABLE_FOUND, Value::Address(holder)),
                    None => (VARIABLE_NOT_FOUND, Value::Bits(0)),
                };
                answer_at(machine, out, answer)
            }
            Self::AddVariable => {
                let out = argument(1).memory()?;
                let crc = name(argument(2))?;
                if let Some(holder) = holder(machine, crc)? {
                    return answer_at(machine, out, (VARIABLE_FOUND, Value::Address(holder)));
                }
                let holder = machine.allocate();
                machine.environment.holders.insert(crc, holder);
                let lock_out = arguments.stack.get(1).copied().unwrap_or(Value::Bits(0));
                if lock_out != Value::Bits(0) {
                    let lock = argument(0).memory()?.at(ENVIRONMENT_LOCK);
                    machine.write(lock, DWORD, Value::Bits(machine.thread_id()))?;
                    machine.write(lock.at(LOCK_COUNT), DWORD, Value::Bits(1))?;
                    machine.write(lock.at(LOCK_SLIM), QWORD, Value::Bits(LOCK_HELD))?;
                    machine.write(lock_out.memory()?, QWORD, Value::Address(lock))?;
                }
                answer_at(machine, out, (VARIABLE_ADDED, Value::Address(holder)))
            }
            Self::AllocatorOf => {
                let allocator = argument(0).memory()?.at(ENVIRONMENT_ALLOCATOR);
                Ok(Returned::integer(machine.read(allocator, QWORD)?))
            }
            Self::SpinLock => {
                let lock = argument(0).memory()?;
                let owner = machine.read(lock, DWORD)?.bits()?;
                if owner != 0 && owner != machine.thread_id() {
                    return Err(MachineError::Locked(lock));
                }
                machine.write(lock, DWORD, Value::Bits(machine.thread_id()))?;
                let count = machine.read(lock.at(LOCK_COUNT), DWORD)?.bits()?;
                machine.write(lock.at(LOCK_COUNT), DWORD, Value::Bits(count + 1))?;
                Ok(done)
            }
            Self::ReleaseVariable => {
                let Value::Address(holder) = machine.read(argument(0).memory()?, QWORD)? else {
                    return Ok(done);
                };
                let holds = machine.read(holder.at(HOLDER_HOLDS), DWORD)?.bits()?;
                if holds <= ENVIRONMENT_HOLD {
                    // The environment keeps each variable for the life of the program.
                    return Err(MachineError::Undropped(holder));
                }
                machine.write(holder.at(HOLDER_HOLDS), DWORD, Value::Bits(holds - 1))?;
                Ok(done)
            }
            Self::SystemAllocate | Self::OperatorNew | Self::Allocate | Self::AlignedAllocate => {
                Ok(Returned::integer(Value::Address(machine.allocate())))
            }
            Self::SystemResize => Ok(Returned::integer(Value::Bits(NOT_RESIZED))),
            Self::WakeAll => Ok(done),
            Self::SystemFree | Self::Free => {
                machine.free(argument(1).memory()?)?;
                Ok(done)
            }
            Self::RuntimeFree => {
                if argument(0) != Value::Bits(0) {
                    machine.free(argument(0).memory()?)?;
                }
                Ok(done)
            }
            Self::InitializeLock | Self::ReleaseLock => {
                machine.write(argument(0).memory()?, QWORD, Value::Bits(LOCK_FREE))?;
                Ok(done)
            }
            Self::AcquireLock => {
                let lock = argument(0).memory()?;
                if machine.read(lock, QWORD)?.bits()? != LOCK_FREE {
                    return Err(MachineError::Locked(lock));
                }
                machine.write(lock, QWORD, Value::Bits(LOCK_HELD))?;
                Ok(done)
            }
            Self::CompareCaseless => {
                let first = machine
                    .c_string(argument(0).memory()?)?
                    .to_ascii_lowercase();
                let second = machine
                    .c_string(argument(1).memory()?)?
                    .to_ascii_lowercase();
                Ok(difference(&first, &second))
            }
            Self::CompareTypes => {
                let first = machine.c_string(argument(0).memory()?.at(TYPE_NAME))?;
                let second = machine.c_string(argument(1).memory()?.at(TYPE_NAME))?;
                Ok(difference(&first, &second))
            }
            Self::ToUpper | Self::ToLower => {
                // Past ASCII the case is the locale's, which the program may set (`setlocale`,
                // called at `0x147966c5b`): the machine refuses it.
                let character = (argument(0).bits()? & u128::from(u32::MAX)) as u32;
                let ascii = u8::try_from(character)
                    .ok()
                    .filter(|_| character <= LAST_ASCII)
                    .ok_or(MachineError::LocaleCharacter(character))?;
                let changed = if self == Self::ToUpper {
                    ascii.to_ascii_uppercase()
                } else {
                    ascii.to_ascii_lowercase()
                };
                Ok(Returned::integer(Value::Bits(u128::from(changed))))
            }
            Self::InvalidParameter | Self::ReportFailure | Self::LengthError => {
                Err(MachineError::Ended(self))
            }
            Self::NetworkToHostShort => {
                let short = (argument(0).bits()? & u128::from(u16::MAX)) as u16;
                Ok(Returned::integer(Value::Bits(u128::from(
                    short.swap_bytes(),
                ))))
            }
            Self::NetworkToHostLong => {
                let long = (argument(0).bits()? & u128::from(u32::MAX)) as u32;
                Ok(Returned::integer(Value::Bits(u128::from(
                    long.swap_bytes(),
                ))))
            }
            Self::OfSingle(function) => Ok(Returned {
                integer: Value::Bits(0),
                float: Value::of_float(function.of(arguments.floats[0].float()?)),
            }),
            Self::OfTwoSingles(function) => Ok(Returned {
                integer: Value::Bits(0),
                float: Value::of_float(
                    function.of(arguments.floats[0].float()?, arguments.floats[1].float()?),
                ),
            }),
            Self::Round => {
                let bits = arguments.floats[0].part(0, QWORD)?.bits()?;
                let x = f64::from_bits((bits & u128::from(u64::MAX)) as u64);
                Ok(Returned {
                    integer: Value::Bits(0),
                    float: Value::Bits(u128::from(x.round().to_bits())),
                })
            }
            Self::SineCosine => {
                let x = f64::from(f32::from_bits(
                    (arguments.floats[0].bits()? & u128::from(u32::MAX)) as u32,
                ));
                let (sine, cosine) = x.sin_cos();
                let lanes = u128::from((sine as f32).to_bits())
                    | u128::from((cosine as f32).to_bits()) << u32::BITS;
                Ok(Returned {
                    integer: Value::Bits(0),
                    float: Value::Bits(lanes),
                })
            }
            Self::MemorySet => {
                let target = argument(0).memory()?;
                let byte = (argument(1).bits()? & u128::from(u8::MAX)) as u8;
                machine.fill_bytes(target, byte, count(argument(2))?)?;
                Ok(Returned::integer(Value::Address(target)))
            }
            Self::MemoryCopy => {
                let target = argument(0).memory()?;
                machine.copy_bytes(target, argument(1).memory()?, count(argument(2))?)?;
                Ok(Returned::integer(Value::Address(target)))
            }
        }
    }
}

/// The difference of the first bytes of two C strings that differ, as an int; 0 for the same.
fn difference(first: &[u8], second: &[u8]) -> Returned {
    let difference = first
        .iter()
        .chain([&0])
        .zip(second.iter().chain([&0]))
        .map(|(first, second)| i32::from(*first) - i32::from(*second))
        .find(|difference| *difference != 0)
        .unwrap_or(0);
    Returned::integer(Value::Bits(u128::from(difference as u32)))
}

/// A byte count argument.
fn count(value: Value) -> Result<u32, MachineError> {
    u32::try_from(value.bits()?).map_err(|_| MachineError::Size(u32::MAX))
}

/// The engine's name CRC of `name` ([`NAME_CRC`]).
pub(super) fn name_crc(name: &[u8]) -> u32 {
    crc32fast::hash(&name.to_ascii_lowercase())
}

/// A name CRC argument (a dword).
fn name(value: Value) -> Result<u32, MachineError> {
    u32::try_from(value.bits()? & u128::from(u32::MAX)).map_err(|_| MachineError::Size(DWORD))
}

/// Writes the kind of answer and the holder at `out` and gives `out`.
fn answer_at<H: Host>(
    machine: &mut Machine<'_, H>,
    out: Address,
    (kind, holder): (u128, Value),
) -> Result<Returned, MachineError> {
    machine.write(out, DWORD, Value::Bits(kind))?;
    machine.write(out.at(i64::from(QWORD)), QWORD, holder)?;
    Ok(Returned::integer(Value::Address(out)))
}

/// The environment object, made the first time the code asks for it: its table gives
/// [`Library::FindVariable`], [`Library::AddVariable`] and [`Library::AllocatorOf`], its lock is
/// free and its allocator is the program's.
fn environment<H: Host>(machine: &mut Machine<'_, H>) -> Result<Address, MachineError> {
    if let Some(object) = machine.environment.object {
        return Ok(object);
    }
    let (object, table) = (machine.allocate(), machine.allocate());
    machine.write(object, QWORD, Value::Address(table))?;
    for (entry, function) in [
        (FIND_VARIABLE_ENTRY, Library::FindVariable),
        (ADD_VARIABLE_ENTRY, Library::AddVariable),
        (ALLOCATOR_OF_ENTRY, Library::AllocatorOf),
    ] {
        machine.write(table.at(entry), QWORD, Value::Code(Code::Library(function)))?;
    }
    let lock = object.at(ENVIRONMENT_LOCK);
    machine.write(lock, QWORD, Value::Bits(0))?;
    machine.write(lock.at(LOCK_SLIM), QWORD, Value::Bits(LOCK_FREE))?;
    machine.write(
        object.at(ENVIRONMENT_ALLOCATOR),
        QWORD,
        Value::Address(Address {
            region: Region::Program,
            offset: PROGRAM_ALLOCATOR,
        }),
    )?;
    machine.environment.object = Some(object);
    Ok(object)
}

/// The holder of the environment's variable `crc`: one the code added, or an allocator of
/// [`ALLOCATOR_NAMES`], made the first time the code asks for it, whose table gives
/// [`Library::Allocate`] and [`Library::Free`]; none for another name.
fn holder<H: Host>(
    machine: &mut Machine<'_, H>,
    crc: u32,
) -> Result<Option<Address>, MachineError> {
    if let Some(holder) = machine.environment.holders.get(&crc) {
        return Ok(Some(*holder));
    }
    if !ALLOCATOR_NAMES
        .iter()
        .any(|name| name_crc(name.as_bytes()) == crc)
    {
        return Ok(None);
    }
    let (holder, table) = (machine.allocate(), machine.allocate());
    machine.write(holder.at(HOLDER_CRC), DWORD, Value::Bits(u128::from(crc)))?;
    machine.write(
        holder.at(HOLDER_HOLDS),
        DWORD,
        Value::Bits(ENVIRONMENT_HOLD),
    )?;
    machine.write(holder.at(HOLDER_LOCK), QWORD, Value::Bits(0))?;
    machine.write(holder.at(HOLDER_VALUE), QWORD, Value::Address(table))?;
    for (entry, function) in [
        (ALLOCATE_ENTRY, Library::Allocate),
        (FREE_ENTRY, Library::Free),
    ] {
        machine.write(table.at(entry), QWORD, Value::Code(Code::Library(function)))?;
    }
    machine.environment.holders.insert(crc, holder);
    Ok(Some(holder))
}

#[cfg(test)]
mod tests {
    use nw_content::player_script::PlayerScript;

    use super::*;
    use crate::slayer_script::{ObjectId, Target};

    const ADDED: u32 = 0x1234_5678;
    const HOLDER_BYTES: u128 = 0xd8;
    const HOLDER_ALIGNMENT: u128 = 8;

    /// A host with no objects and no calls.
    #[derive(Clone)]
    struct NoHost;

    impl Host for NoHost {
        fn read(
            _: &mut Machine<'_, Self>,
            object: ObjectId,
            offset: i64,
            _: u32,
        ) -> Result<Value, MachineError> {
            Err(MachineError::NoField { object, offset })
        }

        fn write(
            _: &mut Machine<'_, Self>,
            object: ObjectId,
            offset: i64,
            _: u32,
            _: Value,
        ) -> Result<(), MachineError> {
            Err(MachineError::NoField { object, offset })
        }

        fn call(
            _: &mut Machine<'_, Self>,
            target: Target,
            _: &Arguments,
        ) -> Result<Returned, MachineError> {
            Err(MachineError::NoCall(target))
        }
    }

    fn empty_script() -> PlayerScript {
        PlayerScript {
            texts: Vec::new(),
            functions: Vec::new(),
            data: std::sync::Arc::default(),
            thread_template: Vec::new(),
            item_classes: Vec::new(),
            paperdoll_slots: Vec::new(),
            animations: Vec::new(),
            step_classes: Vec::new(),
            host_calls: Vec::new(),
        }
    }

    fn answer(machine: &mut Machine<'_, NoHost>, out: Address) -> (Value, Value) {
        (
            machine.read(out, DWORD).unwrap(),
            machine.read(out.at(i64::from(QWORD)), QWORD).unwrap(),
        )
    }

    fn call(
        machine: &mut Machine<'_, NoHost>,
        function: Library,
        integers: &[Value],
        stack: Vec<Value>,
    ) -> Value {
        let mut arguments = Arguments::integers(integers);
        arguments.stack = stack;
        function.run(machine, &arguments).unwrap().integer
    }

    #[test]
    fn the_case_of_ascii_changes_and_no_other_character_is_given() {
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let character = |letter: u8| [Value::Bits(u128::from(letter))];
        assert_eq!(
            call(&mut machine, Library::ToUpper, &character(b'f'), Vec::new()),
            Value::Bits(u128::from(b'F'))
        );
        assert_eq!(
            call(&mut machine, Library::ToLower, &character(b'F'), Vec::new()),
            Value::Bits(u128::from(b'f'))
        );
        assert_eq!(
            call(&mut machine, Library::ToUpper, &character(b'7'), Vec::new()),
            Value::Bits(u128::from(b'7'))
        );
        let past_ascii = Arguments::integers(&character(0xe9));
        assert_eq!(
            Library::ToUpper.run(&mut machine, &past_ascii),
            Err(MachineError::LocaleCharacter(0xe9))
        );
    }

    /// The names of two types of the client, as their data holds them.
    #[test]
    fn types_compare_by_their_names() {
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let mut of = |name: &[u8]| {
            let data = machine.allocate();
            for (at, byte) in (TYPE_NAME..).zip(name.iter().chain([&0])) {
                machine
                    .write(data.at(at), 1, Value::Bits(u128::from(*byte)))
                    .unwrap();
            }
            Value::Address(data)
        };
        let context = of(b".?AVClientContext@MB@@");
        let same = of(b".?AVClientContext@MB@@");
        let screens = of(b".?AVUiDataManager@Javelin@@");
        let mut compare = |types: [Value; 2]| {
            let compared = call(&mut machine, Library::CompareTypes, &types, Vec::new());
            compared.bits().unwrap() as u32 as i32
        };
        assert_eq!(compare([context, same]), 0);
        assert!(compare([context, screens]) < 0);
        assert!(compare([screens, context]) > 0);
    }

    #[test]
    fn a_network_integer_has_its_bytes_reversed() {
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        assert_eq!(
            call(
                &mut machine,
                Library::NetworkToHostShort,
                &[Value::Bits(0xdead_1234)],
                Vec::new()
            ),
            Value::Bits(0x3412)
        );
        assert_eq!(
            call(
                &mut machine,
                Library::NetworkToHostLong,
                &[Value::Bits(0xdead_1234_5678_9abc)],
                Vec::new()
            ),
            Value::Bits(0xbc9a_7856)
        );
    }

    #[test]
    fn the_imported_float_functions_give_their_values() {
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let mut run = |name: &str, x: u64, y: f32| {
            let mut arguments = Arguments::integers(&[]);
            arguments.floats[0] = Value::Bits(u128::from(x));
            arguments.floats[1] = Value::of_float(y);
            let function = Library::import(name).unwrap();
            let returned = function.run(&mut machine, &arguments).unwrap();
            returned.float.bits().unwrap() as u64
        };
        for (name, x, y, result) in [
            (ARC_COSINE, 1.0, 0.0, 0.0),
            (COMMON_LOGARITHM, 100.0, 0.0, 2.0),
            (LOGARITHM, 1.0, 0.0, 0.0),
            (SINE, 0.0, 0.0, 0.0),
            (COSINE, 0.0, 0.0, 1.0),
            (ARC_TANGENT_OF_TWO, 1.0, 0.0, std::f32::consts::FRAC_PI_2),
            (FLOAT_REST, -5.5, 2.0, -1.5),
            (POWER, 2.0, 3.0, 8.0),
        ] {
            let given = f32::from_bits(run(name, u64::from(f32::to_bits(x)), y) as u32);
            assert!((given - result).abs() <= f32::EPSILON, "{name}: {given}");
        }
        for (x, result) in [(2.5, 3.0), (-2.5, -3.0), (2.4, 2.0)] {
            assert_eq!(f64::from_bits(run(ROUND, f64::to_bits(x), 0.0)), result);
        }
    }

    #[test]
    fn a_number_s_hash_adds_the_halves_of_the_product() {
        const TWO_TO_32: u64 = 1 << u32::BITS;
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let mut hash = |number: u64| {
            let arguments = Arguments::integers(&[Value::Bits(number.into())]);
            let done = Library::HashNumber.run(&mut machine, &arguments).unwrap();
            done.integer.bits().unwrap() as u64
        };
        assert_eq!(hash(1), HASH_FACTOR);
        assert_eq!(hash(TWO_TO_32), HASH_FACTOR.rotate_left(u32::BITS));
    }

    #[test]
    fn the_sine_and_cosine_are_the_two_low_singles() {
        const ANGLE: f32 = std::f32::consts::FRAC_PI_6;
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let mut arguments = Arguments::integers(&[]);
        arguments.floats[0] = Value::Bits(u128::from(ANGLE.to_bits()));
        let lanes = Library::SineCosine
            .run(&mut machine, &arguments)
            .unwrap()
            .float
            .bits()
            .unwrap();
        let single = |lane: u32| f32::from_bits((lanes >> (lane * u32::BITS)) as u32);
        assert!((single(0) - 0.5).abs() <= f32::EPSILON);
        assert!((single(1) - 3.0_f32.sqrt() / 2.0).abs() <= f32::EPSILON);
        assert_eq!(lanes >> (2 * u32::BITS), 0);
    }

    #[test]
    fn the_environment_adds_a_variable_once_and_finds_it() {
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let environment = call(&mut machine, Library::Environment, &[], Vec::new());
        assert_eq!(
            call(&mut machine, Library::Environment, &[], Vec::new()),
            environment
        );
        let (out, lock_out) = (machine.allocate(), machine.allocate());
        let crc = Value::Bits(u128::from(ADDED));
        let size = Value::Bits(HOLDER_BYTES);
        call(
            &mut machine,
            Library::AddVariable,
            &[environment, Value::Address(out), crc, size],
            vec![Value::Bits(HOLDER_ALIGNMENT), Value::Address(lock_out)],
        );
        let (kind, holder) = answer(&mut machine, out);
        assert_eq!(kind, Value::Bits(VARIABLE_ADDED));
        let lock = environment.address().unwrap().at(ENVIRONMENT_LOCK);
        assert_eq!(machine.read(lock_out, QWORD), Ok(Value::Address(lock)));
        assert_eq!(
            machine.read(lock, DWORD),
            Ok(Value::Bits(machine.thread_id()))
        );
        assert_eq!(machine.read(lock.at(LOCK_COUNT), DWORD), Ok(Value::Bits(1)));
        call(
            &mut machine,
            Library::AddVariable,
            &[environment, Value::Address(out), crc, size],
            vec![Value::Bits(HOLDER_ALIGNMENT), Value::Bits(0)],
        );
        assert_eq!(
            answer(&mut machine, out),
            (Value::Bits(VARIABLE_FOUND), holder)
        );
        call(
            &mut machine,
            Library::FindVariable,
            &[environment, Value::Address(out), crc],
            Vec::new(),
        );
        assert_eq!(
            answer(&mut machine, out),
            (Value::Bits(VARIABLE_FOUND), holder)
        );
    }

    #[test]
    fn the_environment_finds_its_allocators_and_no_other_name() {
        let script = empty_script();
        let mut machine = Machine::new(&script, NoHost).unwrap();
        let environment = call(&mut machine, Library::Environment, &[], Vec::new());
        let out = Value::Address(machine.allocate());
        let system = Value::Bits(u128::from(name_crc(b"SystemAllocator")));
        call(
            &mut machine,
            Library::FindVariable,
            &[environment, out, system],
            Vec::new(),
        );
        let (kind, holder) = answer(&mut machine, out.address().unwrap());
        assert_eq!(kind, Value::Bits(VARIABLE_FOUND));
        let table = machine
            .read(holder.address().unwrap().at(HOLDER_VALUE), QWORD)
            .unwrap();
        assert_eq!(
            machine.read(table.address().unwrap().at(ALLOCATE_ENTRY), QWORD),
            Ok(Value::Code(Code::Library(Library::Allocate)))
        );
        let other = Value::Bits(u128::from(ADDED));
        call(
            &mut machine,
            Library::FindVariable,
            &[environment, out, other],
            Vec::new(),
        );
        assert_eq!(
            answer(&mut machine, out.address().unwrap()),
            (Value::Bits(VARIABLE_NOT_FOUND), Value::Bits(0))
        );
        assert_eq!(
            call(
                &mut machine,
                Library::AllocatorOf,
                &[environment],
                Vec::new()
            ),
            Value::Address(Address {
                region: Region::Program,
                offset: PROGRAM_ALLOCATOR,
            })
        );
    }
}
