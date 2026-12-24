// SPDX-License-Identifier: AGPL-3.0-or-later
//! Byte strings as a list of hex texts (serde `with`).

use serde::{Deserialize, Deserializer, Serializer, de::Error};

pub fn serialize<S: Serializer>(list: &[Vec<u8>], to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(list.iter().map(hex::encode))
}

pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Vec<u8>>, D::Error> {
    Vec::<String>::deserialize(from)?
        .iter()
        .map(|text| hex::decode(text).map_err(D::Error::custom))
        .collect()
}
