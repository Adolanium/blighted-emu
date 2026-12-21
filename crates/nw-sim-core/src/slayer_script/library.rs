// SPDX-License-Identifier: AGPL-3.0-or-later
//! The library code the script's functions call that the table does not hold: functions of the
//! C runtime and of the engine's core (its environment of named variables, its allocators, its
//! spin lock) that the machine runs itself. Each one does what the client's code at its address
//! does; the proof is named at each.
//!
//! The engine's environment holds its allocators by name: the code finds one with the CRC of
//! its name ([`NAME_CRC`], [`FIND_VARIABLE`]), keeps the variable's holder, and calls the
//! allocator in it through its table. The machine's environment holds the allocators the code
//! asks for ([`ALLOCATOR_NAMES`]); their memory is the machine's heap.

use std::collections::BTreeMap;

use super::MachineError;
use super::machine::{Arguments, Host, Machine, Returned};
use super::value::{Address, Code, DWORD, QWORD, Value};

/// `atexit` (`0x147aa7ebc`, the C runtime's): registers a function to run when the program
/// ends. The machine keeps the list; the server never ends a template's program.
const AT_EXIT: u64 = 0x1_47aa_7ebc;
/// The CRC-32 of a C string with `A` to `Z` made lowercase (`FUN_1413f9730`; table
/// `DAT_147fe7770`): the engine's name CRC. Gives 0 for no string.
const NAME_CRC: u64 = 0x1_413f_9730;
/// Finds a variable of the engine's environment (`FUN_141414ca0`): (out, name CRC); writes
/// the kind of answer (a dword) and the variable's holder at `out` and gives `out`.
const FIND_VARIABLE: u64 = 0x1_4141_4ca0;
/// The kind of answer of [`FIND_VARIABLE`] for a variable it found (the callers test for 2).
const VARIABLE_FOUND: u128 = 2;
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

/// The imported functions the code calls (`dll!function`, as the table names them).
const INITIALIZE_LOCK: &str = "KERNEL32.dll!InitializeSRWLock";
const ACQUIRE_LOCK: &str = "KERNEL32.dll!AcquireSRWLockExclusive";
const RELEASE_LOCK: &str = "KERNEL32.dll!ReleaseSRWLockExclusive";
const ALIGNED_ALLOCATE: &str = "api-ms-win-crt-heap-l1-1-0.dll!_aligned_malloc";
const COMPARE_CASELESS: &str = "api-ms-win-crt-string-l1-1-0.dll!_stricmp";
const INVALID_PARAMETER: &str =
    "api-ms-win-crt-runtime-l1-1-0.dll!_invalid_parameter_noinfo_noreturn";
const REPORT_FAILURE: &str = "api-ms-win-crt-runtime-l1-1-0.dll!_invoke_watson";
const LENGTH_ERROR: &str = "MSVCP140.dll!?_Xlength_error@std@@YAXPEBD@Z";
const MEMORY_SET: &str = "VCRUNTIME140.dll!memset";
const MEMORY_COPY: &str = "VCRUNTIME140.dll!memcpy";
const MEMORY_MOVE: &str = "VCRUNTIME140.dll!memmove";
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

/// A library function of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Library {
    /// [`AT_EXIT`].
    AtExit,
    /// [`NAME_CRC`].
    NameCrc,
    /// [`FIND_VARIABLE`].
    FindVariable,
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
    /// [`ALIGNED_ALLOCATE`]: (size, alignment).
    AlignedAllocate,
    /// [`COMPARE_CASELESS`]: (first, second); the difference of the first bytes that differ
    /// with `A` to `Z` made lowercase, as an int.
    CompareCaseless,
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
}

/// The environment's variables, by name CRC: the holder of each.
#[derive(Debug, Default)]
pub struct Environment {
    holders: BTreeMap<u32, Address>,
}

impl Library {
    /// The library function at `address` of the program.
    #[must_use]
    pub const fn at(address: u64) -> Option<Self> {
        Some(match address {
            AT_EXIT => Self::AtExit,
            NAME_CRC => Self::NameCrc,
            FIND_VARIABLE => Self::FindVariable,
            SPIN_LOCK => Self::SpinLock,
            RELEASE_VARIABLE => Self::ReleaseVariable,
            SYSTEM_ALLOCATE => Self::SystemAllocate,
            SYSTEM_FREE => Self::SystemFree,
            SYSTEM_RESIZE => Self::SystemResize,
            OPERATOR_NEW => Self::OperatorNew,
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
            ALIGNED_ALLOCATE => Self::AlignedAllocate,
            COMPARE_CASELESS => Self::CompareCaseless,
            INVALID_PARAMETER => Self::InvalidParameter,
            REPORT_FAILURE => Self::ReportFailure,
            LENGTH_ERROR => Self::LengthError,
            MEMORY_SET => Self::MemorySet,
            MEMORY_COPY | MEMORY_MOVE => Self::MemoryCopy,
            _ => return None,
        })
    }

    /// Runs the function with `arguments` on `machine`.
    ///
    /// # Errors
    ///
    /// Returns [`MachineError`] when the arguments are not what the function takes, or the code
    /// asks for a variable the environment does not have.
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
            Self::NameCrc => {
                if argument(0) == Value::Bits(0) {
                    return Ok(done);
                }
                let name = machine.c_string(argument(0).address()?)?;
                Ok(Returned::integer(Value::Bits(u128::from(name_crc(&name)))))
            }
            Self::FindVariable => {
                let out = argument(0).address()?;
                let crc = u32::try_from(argument(1).bits()? & u128::from(u32::MAX))
                    .map_err(|_| MachineError::Size(DWORD))?;
                let holder = holder(machine, crc)?;
                machine.write(out, DWORD, Value::Bits(VARIABLE_FOUND))?;
                machine.write(out.at(i64::from(QWORD)), QWORD, Value::Address(holder))?;
                Ok(Returned::integer(Value::Address(out)))
            }
            Self::SpinLock => {
                let lock = argument(0).address()?;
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
                let Value::Address(holder) = machine.read(argument(0).address()?, QWORD)? else {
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
            Self::SystemFree | Self::Free => {
                machine.free(argument(1).address()?)?;
                Ok(done)
            }
            Self::InitializeLock | Self::ReleaseLock => {
                machine.write(argument(0).address()?, QWORD, Value::Bits(LOCK_FREE))?;
                Ok(done)
            }
            Self::AcquireLock => {
                let lock = argument(0).address()?;
                if machine.read(lock, QWORD)?.bits()? != LOCK_FREE {
                    return Err(MachineError::Locked(lock));
                }
                machine.write(lock, QWORD, Value::Bits(LOCK_HELD))?;
                Ok(done)
            }
            Self::CompareCaseless => {
                let first = machine
                    .c_string(argument(0).address()?)?
                    .to_ascii_lowercase();
                let second = machine
                    .c_string(argument(1).address()?)?
                    .to_ascii_lowercase();
                let difference = first
                    .iter()
                    .chain([&0])
                    .zip(second.iter().chain([&0]))
                    .map(|(first, second)| i32::from(*first) - i32::from(*second))
                    .find(|difference| *difference != 0)
                    .unwrap_or(0);
                Ok(Returned::integer(Value::Bits(u128::from(
                    difference as u32,
                ))))
            }
            Self::InvalidParameter | Self::ReportFailure | Self::LengthError => {
                Err(MachineError::Ended(self))
            }
            Self::MemorySet => {
                let target = argument(0).address()?;
                let byte = (argument(1).bits()? & u128::from(u8::MAX)) as u8;
                machine.fill_bytes(target, byte, count(argument(2))?)?;
                Ok(Returned::integer(Value::Address(target)))
            }
            Self::MemoryCopy => {
                let target = argument(0).address()?;
                machine.copy_bytes(target, argument(1).address()?, count(argument(2))?)?;
                Ok(Returned::integer(Value::Address(target)))
            }
        }
    }
}

/// A byte count argument.
fn count(value: Value) -> Result<u32, MachineError> {
    u32::try_from(value.bits()?).map_err(|_| MachineError::Size(u32::MAX))
}

/// The engine's name CRC of `name` ([`NAME_CRC`]).
fn name_crc(name: &[u8]) -> u32 {
    crc32fast::hash(&name.to_ascii_lowercase())
}

/// The holder of the environment's variable `crc`, made the first time the code asks for it:
/// an allocator of [`ALLOCATOR_NAMES`] whose table gives [`Library::Allocate`] and
/// [`Library::Free`].
fn holder<H: Host>(machine: &mut Machine<'_, H>, crc: u32) -> Result<Address, MachineError> {
    if let Some(holder) = machine.environment.holders.get(&crc) {
        return Ok(*holder);
    }
    if !ALLOCATOR_NAMES
        .iter()
        .any(|name| name_crc(name.as_bytes()) == crc)
    {
        return Err(MachineError::NoEnvironmentVariable(crc));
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
    Ok(holder)
}
