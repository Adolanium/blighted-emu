// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MB::VariationComponentReplicatedState` (class 14): the row of the variant a slice shows, in
//! its variation table. A row below 256 is one byte (`Variation Index`, `01 01 row`), a higher
//! one two bytes, big end first (`Variation Index 16 Bit`, `01 02 row:u16`; Observed: all 74
//! retail start object cards).

/// The class.
pub const VARIATION_TYPE_INDEX: u64 = 14;
/// The slot byte.
const HEAD: u8 = 0x01;
/// The child mask of a row of one byte.
const INDEX_8_BIT: u8 = 0x01;
/// The child mask of a row of two bytes.
const INDEX_16_BIT: u8 = 0x02;

/// The state body of row `row`.
pub fn variation_body(row: u16) -> Vec<u8> {
    match u8::try_from(row) {
        Ok(small) => vec![HEAD, INDEX_8_BIT, small],
        Err(_) => {
            let [high, low] = row.to_be_bytes();
            vec![HEAD, INDEX_16_BIT, high, low]
        }
    }
}

/// The row that the state body `body` names.
pub fn variation_row(body: &[u8]) -> Option<u16> {
    match *body {
        [HEAD, INDEX_8_BIT, row] => Some(u16::from(row)),
        [HEAD, INDEX_16_BIT, high, low] => Some(u16::from_be_bytes([high, low])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_takes_one_byte_below_256_and_two_above() {
        assert_eq!(variation_body(0xe3), [0x01, 0x01, 0xe3]);
        assert_eq!(variation_body(0x02a3), [0x01, 0x02, 0x02, 0xa3]);
        for row in [0, 0xff, 0x100, u16::MAX] {
            assert_eq!(variation_row(&variation_body(row)), Some(row));
        }
        assert_eq!(variation_row(&[0x01]), None);
    }
}
