# Hits and damage events

Date: 2026-09-04.

Build: Steam build `22469132`, `Bin64/NewWorld.exe`, image base `0x140000000`.

This note decodes `DamageReceiverComponentClientFacet_OnDamageDealt` (2071), `VitalsComponentClientFacet_OnDamage` (3601), and `DamageReceiverComponentReplicatedState` (1528).

The game was not run. Easy Anti-Cheat was not analyzed. No body bytes, names, ids, positions, tokens, or IP addresses are in this note. Float spreads are rounded.

Labels: **Observed**, **Inferred**, **Unknown**.

## Method

Same Ghidra settings as the mob-spawn note: heap `16G`, `-max-cpu 10`, ten decompiler threads, existing project, analysis off. REA `open_binary` was not called. No REA Evidence ID.

Capture checks used the reliable-frame join. Sessions: training dummy, one catacombs session, one player-death session.

## 1. Type 2071

**Observed.** Unmarshal `FUN_14656ce90` (`0x14656ce90`) calls `FUN_1465b4b50` (`0x1465b4b50`). The body reader is `FUN_1415095d0` then `FUN_145ce7230` (`0x145ce7230`).

| Step | Reader | Size |
|---|---|---|
| 1 | `FUN_1415095d0` | two `u64` big-endian |
| 2 | `FUN_140878610` | 16 raw bytes |
| 3 | `FUN_14087ad90` | one `u64` big-endian |
| 4 | `FUN_14087a220` | one `u32` big-endian |
| 5 | `FUN_14087a220` | one `u32` big-endian |
| 6 | `FUN_140878610` | 2 raw bytes |
| 7 | `FUN_14087b5c0` | prefix count |
| 8 | `FUN_145b56640` | that many items |

**Observed.** One item is one byte, then two values passed through `FUN_14087a270` (`0x14087a270`). That function byte-swaps a `u32`. `Ordinal_14` is the swap. The two words are big-endian `f32` values: the constant word `1065353216` is the float `1.0`.

**Observed.** Every type 2071 body in the three sessions is 60 bytes, and byte 50 is the prefix value 1, so there is one item.

| Session | Bodies | Failures of this size rule |
|---|---:|---:|
| Training dummy | 93 | 0 |
| Catacombs | 1,011 | 0 |
| Player-death session | 99 | 0 |

Total 1,203 bodies. The fixed head is 50 bytes, the prefix is 1 byte, and the item is 9 bytes. 50 + 1 + 9 = 60. The reader ends on the last byte of each of these bodies.

**Observed.** On the dummy, the item tag byte is 11 on 86 bodies and 14 on 7 bodies. The first float is 0 at the low end, 82.4 at the median, and 2790.7 at the high end (93 samples). The second float is 1.0 on all 93. In the catacombs the second float runs from 0.55 to 0.82 (1,011 samples). In the death session it runs from 0.69 to 0.98 (99 samples).

**Inferred.** The first float is the hit amount. The second float is a scale that stays 1 against a training dummy and drops below 1 in a real fight. The tag byte is a small kind code, not an entity id. This pass does not name the kind.

**Later finding.** The fields are named now (`crates/nw-messages/src/combat.rs`, `crates/nw-messages/src/facet.rs`). The head is a facet header: a component and the entity it belongs to. That is why no head word matched a replication key. The tag byte is the damage type, the `IntID` of its `DamageTypeData` row. The first float is the amount. The second float is the share of the raw damage that the armor let through. The 2 raw bytes are flags, for example `0x0008` killed, `0x0020` can crit, `0x0040` crit, `0x0080` resisted, `0x0100` head shot.

**Observed.** The same 60-byte layout was applied to every type 2071 body in the 695 ledgers, not only the three fight sessions. 100,831 bodies have length 60 and a prefix count below 8.

**Observed.** Each 4-byte word at offsets 0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, and 44 was read big-endian and little-endian. The `u16` at offset 48 and the tag byte at offset 51 were read as well. Each value was compared with crc32 of these id sets: ability `id` (702), ability `weaponTag` (32), creature `id` (8,673), creature `VitalsID` (8,673), creature `VitalsCategories` (14,111), item `id` (37,559), status-effect `id` (4,521). Both the raw spelling and the lower-case spelling are in each set.

**Observed.** Match counts are 0 for every field against every set, with two exceptions. Big-endian offset 20 matches an item id on 5 of 100,831 bodies. Little-endian offset 32 matches an item id on 5 of 100,831 bodies. Ability id and weapon tag match 0 bodies on every field, including offsets 40 and 44. Five matches do not name the weapon of a hit. No guid table was used. The local ability records have `id` and `weaponTag` only.

**Observed.** The first record of the latest client type 1589 on the same connection, when it is under 1 s old, supplies attack bits 9, 10, 13, and 15. All 100,831 hits had such a mask. The first-float spread while each bit is set is in the combat note. A hit can set more than one of these bits, so the four spreads are not a partition. They are not a weapon split.

## 2. Type 3601

**Observed.** Unmarshal `FUN_146567bf0` (`0x146567bf0`) calls `FUN_14658c360` (`0x14658c360`). After the two `u64` values it reads one `u64` big-endian, then `FUN_1465e66d0` (`0x1465e66d0`): 2 raw bytes, one swapped `u32`, `FUN_1415acfc0` (three swapped `u32` values), and `FUN_1466a1d40`. That last function reads a prefix count and calls `FUN_145ce6260` once per item.

**Observed.** Body sizes: catacombs 79 of 80 are 52 bytes and 1 is 61 bytes. The death session is 16 of 17 at 52 bytes and 1 at 61 bytes.

**Observed.** `FUN_145ce6260` (`0x145ce6260`) reads one byte and two big-endian floats, 9 bytes. The head before the item count is 42 bytes. Across all 695 ledgers, type 3601 has 29,937 bodies and 29,937 end on `42 + prefix + 9 × count`. Failures: 0.

## 3. Type 1528

**Observed.** `MB::DamageReceiverComponentReplicatedState`. Unmarshal `FUN_14659bbf0` (`0x14659bbf0`) builds the object in `FUN_1466f8310` (`0x1466f8310`). The instance vtable is `0x148551480`. Virtual `+0x90` is `FUN_1417b4110`, the same bundle reader as type 15.

**Observed.** The constructor registers three children, all on slot 0:

| Child | Name | Field vtable | Reader `+0x30` | Bytes when present |
|---|---|---|---|---|
| 0 | `isBlockActive` | `0x14803f098` | `FUN_1417b3cb0` (`0x1417b3cb0`) | 1 raw byte, must be below 2 |
| 1 | `blockWeaponSlotAlias` | `0x148551410` | `FUN_1432d9510` (`0x1432d9510`) | one `u32` (`FUN_14087a220`) |
| 2 | `debugCritChance` | `0x1480ff160` | `FUN_142a42f30` (`0x142a42f30`) | one `u32` swap (`FUN_14087a270`) |

The `+0x30` targets were read from the three field vtables in the existing Ghidra project (read-only, analysis off, heap `16G`, `-max-cpu 10`, `cpu.core.override=10`). The decompiles are `<re-scratch>/scratch-m6/out7`. `FUN_1417b3cb0` reads 1 raw byte (`FUN_140878610` length 1) and keeps it only below 2. `FUN_1432d9510` calls `FUN_14087a220`. `FUN_142a42f30` calls `FUN_14087a270`; the same reader carries the big-endian `f32` stamina children in the replication-rate note. REA `open_binary` was not called. No REA Evidence ID.

**Observed.** The slot-0 reader with widths (1, 4, 4) was applied to every type 1528 member the extended walk reached in all 695 ledgers. Reached members: 92,087. Members that end on a valid next header: 92,086. Boundary failures: 1. Short reads: 6. Member lengths: 2 bytes on 2 bodies (no child), 3 bytes on 15,986 bodies (child 0 only), 7 bytes on 76,099 bodies (children 0 and 1). Child 2 (`debugCritChance`) is present on 0 of 92,087 bodies. 1 + 1 + 1 = 3 and 1 + 1 + 1 + 4 = 7 match the reader sizes above.

**Inferred.** Child 0 is a flag byte. Child 1 is a 4-byte alias word. Child 2 is a 4-byte word that the captures never send. Type 1528 is not the per-hit damage. That is type 2071.

## Files read

- `docs/re/2026-09-02-replication-and-movement.md`
- `docs/re/2026-09-04-m6-vitals-state.md`
- Ghidra program `NewWorld.exe` in `<re-scratch>/ghidra`, read-only

## Round 3

Round 2 task 1, the head integers of types 2071, 3601, 4299, and 1938.

**Observed.** On 695 ledgers, each big-endian `u64` at the start of those bodies was compared with the replication keys seen on the same connection in the previous 5 s. Match count is 0 for every tested word: 2071 offsets 0 and 8 (101,317 bodies), 3601 offsets 0, 8, and 16 (29,937 bodies), 4299 offsets 0 and 8 (280 bodies), 1938 offsets 0 and 8 (305 bodies). The low 32 bits of those words also match 0 keys.

**Observed.** Where the connection had already received a type 164 body (16 bytes), one of three slices of the type 2071 body matched that 16-byte value on 3,336 of 57,631 bodies. The three slices are the first 8 bytes, the next 8 bytes, and bytes 16 through 31. The test does not say which slice. Each slice's own share is at most that 5.8%.

**Observed.** The 16 bytes at offset 16 of type 2071 equal a type 10 `GdeRef` from the same ledger on 10,628 of 101,317 bodies (10.5%). They equal the first 16 bytes of an `AssetId` on 0 bodies. Type 1791 occurs 0 times, so there is no remove-id comparison.

**Inferred.** None of these head words is the replication key, and none is cleanly the type 164 id. The target and the attacker are not recovered by equality with those two id spaces. See the later finding in section 1.

## Round 3 files

- `<re-scratch>/scratch-m6/round3/scan_round3.py`, log `scan-round3.log`
