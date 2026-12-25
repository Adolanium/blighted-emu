// SPDX-License-Identifier: AGPL-3.0-or-later
//! The targeting profiles (`.curveconfiglist`) that the trees and the creature slices name, from
//! the game paks. A tree node names its profile by asset GUID alone (Observed), so the asset
//! catalog gives the path of each.

use std::collections::HashSet;

use nw_ai::decode::TreeDecoder;
use nw_ai::targeting::{
    Curve, CurveForm, SelectionLimits, TargetInput, TargetSelectionMethod, TargetingProfile,
};
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, paths_of};
use nw_formats::objectstream::{Element, ObjectStreamError};

use super::{AiDataReport, child, slice_root};
use crate::creature_animations::read_entries;
use crate::error::ToolError;
use crate::source::GameSource;

/// The sub id of a profile's asset id (Observed in the asset catalog, all 54).
const PROFILE_SUB_ID: u32 = 0;
/// The fields of a `CurveConfigurationListAsset`, a `CurveConfiguration` and a
/// `TargetSelectionLimits` (Observed names).
const CONFIGURATIONS: &str = "Configurations";
const IDENTIFIER: &str = "Identifier";
const CURVE_TYPE: &str = "Type";
const SLOPE: &str = "Slope";
const EXPONENT: &str = "Konstant";
const X_INTERCEPT: &str = "XIntercept";
const Y_INTERCEPT: &str = "YIntercept";
const INPUT_LIMITS: [&str; 2] = ["InputMin", "InputMax"];
const OUTPUT_LIMITS: [&str; 2] = ["OutputMin", "OutputMax"];
const OUTPUT_SCALE: &str = "OutputScalar";
const METHOD: &str = "TargetSelectionMethod";
const LIMITS: &str = "TargetSelectionLimits";
const MIN_TARGETS: &str = "m_minTargets";
const MAX_TARGETS: &str = "m_maxTargets";
const TOP_EXCLUDE: &str = "m_topTargetsToExclude";
const TAG_FILTERS: &str = "TargetTagFilters";

/// Why a profile cannot be used.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
enum ProfileError {
    /// The file is not an object stream.
    #[error("{0}")]
    Stream(String),
    /// A field is missing.
    #[error("no field {0}")]
    Missing(&'static str),
    /// A field's value has another form.
    #[error(transparent)]
    Value(#[from] ObjectStreamError),
    /// A field holds a value that no known profile has.
    #[error("{field} {value}")]
    Unknown {
        /// The field.
        field: &'static str,
        /// The value.
        value: String,
    },
}

fn need<'a>(element: &'a Element, field: &'static str) -> Result<&'a Element, ProfileError> {
    child(element, field).ok_or(ProfileError::Missing(field))
}

fn number(element: &Element, field: &'static str) -> Result<f32, ProfileError> {
    Ok(need(element, field)?.as_f32()?)
}

fn whole(element: &Element, field: &'static str) -> Result<i64, ProfileError> {
    let value = need(element, field)?.as_u32()?;
    Ok(i64::from(i32::from_be_bytes(value.to_be_bytes())))
}

/// The value of `field` that `of` knows by its enum number.
fn known<T>(
    element: &Element,
    field: &'static str,
    of: impl Fn(i64) -> Option<T>,
) -> Result<T, ProfileError> {
    let value = whole(element, field)?;
    of(value).ok_or_else(|| ProfileError::Unknown {
        field,
        value: value.to_string(),
    })
}

fn count(element: &Element, field: &'static str) -> Result<usize, ProfileError> {
    known(element, field, |value| usize::try_from(value).ok())
}

fn limits_of(element: &Element, [low, high]: [&'static str; 2]) -> Result<[f32; 2], ProfileError> {
    Ok([number(element, low)?, number(element, high)?])
}

fn curve(element: &Element) -> Result<Curve, ProfileError> {
    let identifier = need(element, IDENTIFIER)?.as_string()?;
    Ok(Curve {
        input: TargetInput::named(identifier).ok_or_else(|| ProfileError::Unknown {
            field: IDENTIFIER,
            value: identifier.to_owned(),
        })?,
        form: known(element, CURVE_TYPE, CurveForm::of)?,
        slope: number(element, SLOPE)?,
        exponent: number(element, EXPONENT)?,
        x_intercept: number(element, X_INTERCEPT)?,
        y_intercept: number(element, Y_INTERCEPT)?,
        input_limits: limits_of(element, INPUT_LIMITS)?,
        output_limits: limits_of(element, OUTPUT_LIMITS)?,
        scale: number(element, OUTPUT_SCALE)?,
    })
}

/// The profile `asset` at `path` of the object stream `root`.
fn profile(
    root: &Element,
    asset: [u8; 16],
    path: &str,
    decoder: &mut TreeDecoder,
) -> Result<TargetingProfile, ProfileError> {
    let limits = need(root, LIMITS)?;
    let tags = need(root, TAG_FILTERS)?
        .children
        .iter()
        .map(|tag| Ok(decoder.intern(tag.as_string()?)))
        .collect::<Result<_, ObjectStreamError>>()?;
    Ok(TargetingProfile {
        asset,
        path: decoder.intern(path),
        curves: need(root, CONFIGURATIONS)?
            .children
            .iter()
            .map(curve)
            .collect::<Result<_, _>>()?,
        method: known(root, METHOD, TargetSelectionMethod::of)?,
        limits: SelectionLimits {
            min: count(limits, MIN_TARGETS)?,
            max: count(limits, MAX_TARGETS)?,
            top_exclude: count(limits, TOP_EXCLUDE)?,
        },
        tag_filters: tags,
    })
}

/// The profiles of the asset GUIDs `wanted`, by GUID. One that cannot be read goes into the
/// report.
///
/// # Errors
///
/// Returns [`ToolError`] when a pak cannot be read.
pub(super) fn targeting_profiles(
    source: &GameSource,
    wanted: &HashSet<[u8; 16]>,
    decoder: &mut TreeDecoder,
    report: &mut AiDataReport,
) -> Result<Vec<TargetingProfile>, ToolError> {
    let catalog_entry = HashSet::from([ASSET_CATALOG_ENTRY.to_owned()]);
    let Some(catalog) = read_entries(source, &catalog_entry)?.remove(ASSET_CATALOG_ENTRY) else {
        report
            .skipped
            .insert(ASSET_CATALOG_ENTRY.to_owned(), "not in the paks".to_owned());
        return Ok(Vec::new());
    };
    let keys = wanted.iter().map(|guid| (*guid, PROFILE_SUB_ID)).collect();
    let paths = match paths_of(&catalog, &keys) {
        Ok(paths) => paths,
        Err(error) => {
            report
                .skipped
                .insert(ASSET_CATALOG_ENTRY.to_owned(), error.to_string());
            return Ok(Vec::new());
        }
    };
    for guid in wanted {
        if !paths.contains_key(&(*guid, PROFILE_SUB_ID)) {
            report.skipped.insert(
                format!("targeting profile {}", hex::encode(guid)),
                "not in the asset catalog".to_owned(),
            );
        }
    }
    let mut paths: Vec<([u8; 16], String)> = paths
        .into_iter()
        .map(|((guid, _), path)| (guid, path.to_lowercase()))
        .collect();
    paths.sort_unstable();
    let entries = read_entries(
        source,
        &paths.iter().map(|(_, path)| path.clone()).collect(),
    )?;
    let mut profiles = Vec::new();
    for (guid, path) in paths {
        let read = entries
            .get(&path)
            .ok_or_else(|| ProfileError::Stream("not in the paks".to_owned()))
            .and_then(|bytes| slice_root(bytes).map_err(ProfileError::Stream))
            .and_then(|root| profile(&root, guid, &path, decoder));
        match read {
            Ok(profile) => profiles.push(profile),
            Err(error) => {
                report.skipped.insert(path, error.to_string());
            }
        }
    }
    report.targeting_profiles = profiles.len();
    Ok(profiles)
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;

    const ASSET: [u8; 16] = [3; 16];
    const PATH: &str = "sharedassets/ai/targeting/arena_onlyplayer.curveconfiglist";

    fn field(name: &str, value: Vec<u8>) -> Element {
        Element::with_value(lowercase_crc32(name), value)
    }

    fn float(name: &str, value: f32) -> Element {
        field(name, value.to_be_bytes().to_vec())
    }

    fn int(name: &str, value: i32) -> Element {
        field(name, value.to_be_bytes().to_vec())
    }

    /// The first curve of `arena_onlyplayer.curveconfiglist`, build 25810808, with the type
    /// `kind`.
    fn threat_curve(identifier: &str, kind: i32) -> Element {
        Element::with_children(
            lowercase_crc32("element"),
            vec![
                field(IDENTIFIER, identifier.as_bytes().to_vec()),
                int(CURVE_TYPE, kind),
                float(SLOPE, 1.0),
                float(EXPONENT, 1.0),
                float(X_INTERCEPT, 0.0),
                float(Y_INTERCEPT, 0.2),
                float(INPUT_LIMITS[0], 0.0),
                float(INPUT_LIMITS[1], 10_000_000.0),
                float(OUTPUT_LIMITS[0], 0.0),
                float(OUTPUT_LIMITS[1], 1.0),
                float(OUTPUT_SCALE, 3.0),
            ],
        )
    }

    /// `arena_onlyplayer.curveconfiglist` around `curve`: the best score, one target, `Player`.
    fn arena(curve: Element) -> Element {
        let group = |name: &str, children| Element::with_children(lowercase_crc32(name), children);
        Element {
            children: vec![
                group(CONFIGURATIONS, vec![curve]),
                int(METHOD, 0),
                group(
                    LIMITS,
                    vec![
                        int(MIN_TARGETS, 1),
                        int(MAX_TARGETS, 1),
                        int(TOP_EXCLUDE, 0),
                    ],
                ),
                group(TAG_FILTERS, vec![field("element", b"Player".to_vec())]),
            ],
            ..Element::default()
        }
    }

    #[test]
    fn a_profile_reads_its_curves_limits_and_tags() {
        let mut decoder = TreeDecoder::default();
        let read = profile(&arena(threat_curve("Threat", 0)), ASSET, PATH, &mut decoder)
            .expect("a profile");
        assert_eq!(read.asset, ASSET);
        assert_eq!(decoder.name(read.path), PATH);
        assert_eq!(read.method, TargetSelectionMethod::HighestScore);
        assert_eq!(read.limits.max, 1);
        assert_eq!(decoder.name(read.tag_filters[0]), "Player");
        let [curve] = read.curves[..] else {
            panic!("one curve");
        };
        assert_eq!(curve.input, TargetInput::Threat);
        assert!((curve.output(0.0) - 0.6).abs() < f32::EPSILON);
    }

    #[test]
    fn a_curve_no_known_profile_has_is_refused() {
        let mut decoder = TreeDecoder::default();
        let mut refused = |curve| profile(&arena(curve), ASSET, PATH, &mut decoder).unwrap_err();
        assert_eq!(
            refused(threat_curve("Threat", 5)),
            ProfileError::Unknown {
                field: CURVE_TYPE,
                value: "5".to_owned()
            }
        );
        assert_eq!(
            refused(threat_curve("CustomTarget", 0)),
            ProfileError::Unknown {
                field: IDENTIFIER,
                value: "CustomTarget".to_owned()
            }
        );
    }
}
