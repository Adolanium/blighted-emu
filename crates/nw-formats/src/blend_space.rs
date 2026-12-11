// SPDX-License-Identifier: MIT OR Apache-2.0
//! A blend space (`.bspace`, XML; build 25810808): a parametric animation whose examples are
//! animation clips, each set at a value of the blend parameters (`<ExampleList>`, `AName` and
//! `SetPara0`..). An animation database names a blend space like a clip (Observed:
//! `player.adb` `Nav_Stop` `Stand+Run` plays `unarmed_run_stop_blend`, the file
//! `animations/gameplay/character/player/male/blendspaces/nav_stop/unarmed_run_stop_blend.bspace`
//! with the examples `unarmed_run_stop_b`, `_r`, `unarmed_run_stop`, `_l` and `_b` again over
//! `TravelAngle`).

use crate::mannequin::{MannequinError, Node, parse_tree};

const ROOT_ELEMENT: &str = "ParaGroup";
const EXAMPLE_LIST: &str = "ExampleList";
const EXAMPLE_ELEMENT: &str = "Example";
const NAME_ATTRIBUTE: &str = "AName";
/// The attributes that set an example's blend values: `SetPara0`, `SetPara1` and on.
const PARAMETER_ATTRIBUTE_PREFIX: &str = "SetPara";

/// A blend space: the animation names of its examples, in file order (a name the list holds
/// twice counts twice).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlendSpace {
    /// `AName` of each `<Example>`.
    pub examples: Vec<String>,
    /// The first example whose every blend value is 0 (level ground, no angle); `None` when no
    /// example sits there. Observed: the mount blends of build 25810808 put their level clip
    /// there (`rider_horse_jump_blend`: `ride_horse_forward_jump_up` at `TravelSlope` 0, its
    /// `_uphill` and `_downhill` clips at 0.8 and -0.8).
    pub rest_example: Option<String>,
}

impl BlendSpace {
    /// Reads a `.bspace` file.
    ///
    /// # Errors
    ///
    /// Returns [`MannequinError`] when the XML, its `<ParaGroup>` or its `<ExampleList>` is
    /// missing, or an example has no `AName`.
    pub fn parse(text: &str) -> Result<Self, MannequinError> {
        let root = parse_tree(text)?;
        if root.name != ROOT_ELEMENT {
            return Err(MannequinError::Missing(ROOT_ELEMENT));
        }
        let nodes: Vec<_> = root
            .child(EXAMPLE_LIST)?
            .children
            .iter()
            .filter(|node| node.name == EXAMPLE_ELEMENT)
            .collect();
        let examples = nodes
            .iter()
            .map(|node| {
                node.attribute(NAME_ATTRIBUTE).map(str::to_owned).ok_or(
                    MannequinError::MissingAttribute {
                        element: EXAMPLE_ELEMENT,
                        attribute: NAME_ATTRIBUTE,
                    },
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let at_rest = |node: &&Node| {
            node.attributes
                .iter()
                .filter(|(name, _)| name.starts_with(PARAMETER_ATTRIBUTE_PREFIX))
                .all(|(_, value)| value.parse::<f32>().is_ok_and(|value| value == 0.0))
        };
        let rest_example = nodes
            .iter()
            .zip(&examples)
            .find(|(node, _)| at_rest(node))
            .map(|(_, name)| name.clone());
        Ok(Self {
            examples,
            rest_example,
        })
    }

    /// The length of the blend space in seconds as the engine's animation set gives it: the
    /// average length of all its examples, with no blend parameters and no playback scale
    /// (`IAnimationSet::GetDuration_sec` of a parametric animation; CryEngine 3 documentation,
    /// "Time in CryAnimation"). `length_s` gives an example clip's length; `None` when one
    /// example's length is not known or the space has no example.
    pub fn length_s(&self, length_s: &dyn Fn(&str) -> Option<f64>) -> Option<f64> {
        let lengths: Vec<f64> = self
            .examples
            .iter()
            .map(|name| length_s(name))
            .collect::<Option<_>>()?;
        #[allow(
            clippy::cast_precision_loss,
            reason = "a blend space has a few examples"
        )]
        let count = lengths.len() as f64;
        (!lengths.is_empty()).then(|| lengths.iter().sum::<f64>() / count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `unarmed_run_stop_blend.bspace` of build 25810808, cut to its dimension and examples.
    const RUN_STOP: &str = r#"<ParaGroup>
 <Dimensions>
  <Param Name="TravelAngle" Min="-3.1400001" Max="3.1400001" Cells="9" locked="1"/>
 </Dimensions>
 <ExampleList>
  <Example SetPara0="-3.1400001" AName="unarmed_run_stop_b"/>
  <Example SetPara0="-1.5707999" AName="unarmed_run_stop_r"/>
  <Example SetPara0="0" AName="unarmed_run_stop"/>
  <Example SetPara0="1.5707999" AName="unarmed_run_stop_l"/>
  <Example SetPara0="3.1400001" AName="unarmed_run_stop_b"/>
 </ExampleList>
</ParaGroup>"#;

    #[test]
    fn a_blend_space_lists_its_examples_in_file_order() {
        let space = BlendSpace::parse(RUN_STOP).expect("bspace");
        assert_eq!(
            space.examples,
            [
                "unarmed_run_stop_b",
                "unarmed_run_stop_r",
                "unarmed_run_stop",
                "unarmed_run_stop_l",
                "unarmed_run_stop_b",
            ]
        );
    }

    #[test]
    fn the_rest_example_is_the_one_at_zero_on_every_dimension() {
        let space = BlendSpace::parse(RUN_STOP).expect("bspace");
        assert_eq!(space.rest_example.as_deref(), Some("unarmed_run_stop"));
        // `rider_horse_jump_blend.bspace` of build 25810808, cut to its examples.
        let jump = BlendSpace::parse(
            r#"<ParaGroup><ExampleList>
  <Example SetPara0="-0.80000001" SetPara1="0" AName="ride_horse_forward_jump_up_downhill"/>
  <Example SetPara0="0" SetPara1="0" AName="ride_horse_forward_jump_up"/>
  <Example SetPara0="0.80000001" SetPara1="0" AName="ride_horse_forward_jump_up_uphill"/>
  <Example SetPara0="0" SetPara1="1" AName="ride_horse_forward_jump_up"/>
</ExampleList></ParaGroup>"#,
        )
        .expect("bspace");
        assert_eq!(
            jump.rest_example.as_deref(),
            Some("ride_horse_forward_jump_up")
        );
        let off_rest = BlendSpace::parse(
            r#"<ParaGroup><ExampleList><Example SetPara0="1" AName="a"/></ExampleList></ParaGroup>"#,
        )
        .expect("bspace");
        assert_eq!(off_rest.rest_example, None);
    }

    #[test]
    fn its_length_is_the_average_of_every_example_and_unknown_with_one_unknown() {
        let space = BlendSpace::parse(RUN_STOP).expect("bspace");
        let length = |name: &str| match name {
            "unarmed_run_stop_b" => Some(0.7),
            "unarmed_run_stop_r" | "unarmed_run_stop_l" => Some(0.6),
            "unarmed_run_stop" => Some(0.5),
            _ => None,
        };
        let average = space.length_s(&length).expect("length");
        assert!((average - (0.7 + 0.6 + 0.5 + 0.6 + 0.7) / 5.0).abs() < 1e-9);
        let without_back = |name: &str| (name != "unarmed_run_stop_b").then_some(0.5);
        assert_eq!(space.length_s(&without_back), None);
    }

    #[test]
    fn a_file_with_no_example_list_or_a_nameless_example_is_refused() {
        assert!(BlendSpace::parse("<ParaGroup><Dimensions/></ParaGroup>").is_err());
        assert!(
            BlendSpace::parse(
                "<ParaGroup><ExampleList><Example SetPara0=\"0\"/></ExampleList></ParaGroup>"
            )
            .is_err()
        );
        assert!(BlendSpace::parse("<Other/>").is_err());
    }
}
