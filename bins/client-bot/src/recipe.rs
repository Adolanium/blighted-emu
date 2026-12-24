// SPDX-License-Identifier: AGPL-3.0-or-later
//! Action recipes (plan step 3): the exact message stream of one player action, as data with its
//! proof. A recipe is a TOML file of `recipes/`: the frames of the client's input (1589) run by
//! run, each run's keys, stick, activity and interaction, the other client messages at the frame
//! they went out, and what the client waits for from the server. Its proof names the retail
//! capture and the stretch of one connection it was read from, and the client functions that
//! give the fields their meaning.
//!
//! A recipe is `built`, `catalog` or `unknown`. An unknown recipe names what was searched and what
//! is missing; the bot never plays it. A catalog recipe is a built one but for its message: the
//! shape of a [`MadeCall`] is in no retail capture, so the message is made from the retail item
//! call [`MADE_CALL_CARRIER`] of its stretch, and a failed play of it proves no server fault. [`draft`] writes the runs of a retail stretch, so a built
//! recipe is the retail stream itself; the gate ([`check`]) reads the stretch again and holds the
//! recipe's frames and sends against it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use nw_capture::{ConnectionId, connection_messages, is_retail_capture_path};
use nw_messages::item_calls::{ItemRef, SET_LOCK_STATE_TYPE_INDEX};
use nw_messages::{
    BodyCodec, ClientActivity, ClientControls, ClientInputMsg, ClientKey, FacetHeader, InputDevice,
    InputHead, InputRecord, ItemRepairMsg, RAW_ID_LEN, RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX,
    item_repair,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::scan::{
    ALL_KEYS, ClientSend, FrameRead, client_sends, frames, inputs_of, is_answer_type, read_frames,
};

/// The file extension of a recipe.
pub const RECIPE_EXTENSION: &str = "toml";
/// The emotes one stretch may play: the bot names one emote a play.
const ONE_EMOTE: usize = 1;
/// The new lock targets one stretch may take: the bot names one a play.
const ONE_LOCK: usize = 1;
/// The recipes of the bot, from the crate's directory.
pub const RECIPES_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/recipes");

/// Whether a recipe is played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeStatus {
    /// Read from a retail stretch and checked against it: the bot plays it.
    Built,
    /// As [`RecipeStatus::Built`], but the shape of its message is not from a retail capture
    /// ([`MadeCall`]).
    Catalog,
    /// A part is Unknown: the bot never plays it.
    Unknown,
}

impl RecipeStatus {
    /// Whether the bot plays a recipe of this status.
    pub const fn plays(self) -> bool {
        matches!(self, Self::Built | Self::Catalog)
    }
}

/// The retail message a [`MadeCall`] is made from: the item lock call of the same component
/// (`ItemRepairComponentServerFacet`, 29 retail bodies in 5 ledgers), which names one item from
/// the open bag screen as a repair does. The made call takes its header and its channel.
pub const MADE_CALL_CARRIER: u64 = SET_LOCK_STATE_TYPE_INDEX;

/// What a report says of a catalog recipe.
pub const NOT_FROM_RETAIL: &str =
    "shape not from a retail capture (a failed play is Unknown side, no server fault)";

/// A message whose shape is not from a retail capture: no capture holds 3003, 3007 or 2079, their
/// shapes are the packet catalog's (`nw_messages::item_repair`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MadeCall {
    /// 3003 for parts and coins.
    RepairItem,
    /// 3003 with a repair kit.
    RepairWithKit,
    /// 3007: every worn item.
    RepairAll,
    /// 2079: every item of one UI item class.
    RepairClass,
}

impl MadeCall {
    /// The message type.
    pub const fn type_index(self) -> u64 {
        match self {
            Self::RepairItem | Self::RepairWithKit => item_repair::INITIATE_REPAIR_TYPE_INDEX,
            Self::RepairAll => item_repair::REPAIR_ALL_EQUIPMENT_TYPE_INDEX,
            Self::RepairClass => item_repair::REPAIR_ALL_ITEM_CLASS_TYPE_INDEX,
        }
    }

    /// The body with the header `header`; its item or class is empty until the bot fills it.
    pub fn body(self, header: FacetHeader) -> Vec<u8> {
        const NO_ITEM: ItemRef = ItemRef {
            location: 0,
            slot: 0,
            instance: [0; RAW_ID_LEN],
            extra: 0,
        };
        match self {
            Self::RepairItem | Self::RepairWithKit => ItemRepairMsg::InitiateRepair {
                header,
                item: NO_ITEM,
                use_kit: self == Self::RepairWithKit,
            },
            Self::RepairAll => ItemRepairMsg::RepairAllEquipment { header },
            Self::RepairClass => ItemRepairMsg::RepairAllItemClass {
                header,
                item_class: 0,
            },
        }
        .encode()
    }
}

/// What a recipe's proof names. An unknown recipe with no retail stretch leaves the stretch
/// empty and says in `note` which captures were searched.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Proof {
    /// The retail ledger, a path under the captures folder.
    pub ledger: String,
    /// The connection, `context:number`.
    pub connection: String,
    /// The first Unix ms of the stretch.
    pub from_ms: u64,
    /// The last Unix ms of the stretch.
    pub to_ms: u64,
    /// The client functions of the fields, each with Observed, Inferred or Unknown.
    #[serde(default)]
    pub functions: Vec<String>,
    /// How the stretch was found (the capture's step note, the keys read).
    #[serde(default)]
    pub note: String,
}

impl Proof {
    /// The connection of the proof.
    ///
    /// # Errors
    ///
    /// Returns [`RecipeError::Connection`] when the text does not read.
    pub fn connection_id(&self) -> Result<ConnectionId, RecipeError> {
        self.connection
            .parse()
            .map_err(|reason| RecipeError::Connection {
                text: self.connection.clone(),
                reason,
            })
    }
}

/// What the client waits for from the server before the next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitFor {
    /// The own player is dead (its own state's health is 0).
    Dead,
    /// The own player is alive again.
    Alive,
    /// The own player stands on another level (a level info change, 1635).
    LevelChange,
    /// The own player's place moved by more than a walk (a teleport).
    Teleport,
    /// The server answered the interaction the frames named.
    InteractionAnswer,
}

/// The target a frame is locked on (row 3 of the record, which retail sends in each frame while
/// the lock is on).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockTarget {
    /// The target from before the recipe.
    Held,
    /// The target the bot names for this play.
    New,
}

/// One step of a recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    /// A run of frames that hold the same controls.
    Frames {
        /// How many frames.
        frames: u32,
        /// The keys down, by name ([`key_named`]).
        #[serde(default)]
        keys: Vec<String>,
        /// The left stick (right, forward), none at rest.
        #[serde(default)]
        stick: Option<[f32; 2]>,
        /// The activity: `idle`, `interaction`, `gathering` or `crafting`.
        #[serde(default = "idle_name")]
        activity: String,
        /// Whether the input names an interaction (mask bit 8).
        #[serde(default)]
        interaction: bool,
        /// Whether the input names the bot's emote (row 15 of the record).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        emote: bool,
        /// The lock target of the input (row 3 of the record).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lock: Option<LockTarget>,
        /// Inputs written as the retail frames held them besides the keys (numbers of the
        /// client's input list; the proof's note names them).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        recorded: Vec<u32>,
        /// Inputs the keys, the stick or the activity give that the retail frames left out (the
        /// proof's note names them).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left_out: Vec<u32>,
        /// Whether the bot may hold the run longer or shorter than the retail one (a held key or
        /// a still stretch: each frame of it is the same).
        #[serde(default)]
        stretch: bool,
    },
    /// A client message other than the input, sent after the frame `after_frame` of the recipe
    /// (counted from 0). The bot sends the retail body of the proof's record, with its own
    /// entity and target (`nw_rep_client::rewrite`).
    Send {
        /// The message type.
        type_index: u64,
        /// The ledger record of the retail message.
        record: u32,
        /// The frame it follows.
        after_frame: u32,
        /// The call made from the [`MADE_CALL_CARRIER`] at `record`, in a catalog recipe.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        made: Option<MadeCall>,
    },
    /// The client waits for the server.
    Wait {
        /// What it waits for.
        until: WaitFor,
        /// The longest wait, ms; after it the recipe failed.
        max_ms: u64,
    },
}

fn idle_name() -> String {
    activity_name(ClientActivity::Idle).to_owned()
}

/// One recipe file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    /// The short name (the file name without its extension).
    pub name: String,
    /// The player action.
    pub action: String,
    /// Whether the bot plays it.
    pub status: RecipeStatus,
    /// For an unknown recipe: what was searched and what is missing.
    #[serde(default)]
    pub unknown: Option<String>,
    /// The device of its frames.
    #[serde(default)]
    pub pad: bool,
    /// The keys the retail player held from before the stretch, by name ([`key_named`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<String>,
    /// The retail stretch and the client functions.
    #[serde(default)]
    pub proof: Proof,
    /// The steps.
    #[serde(default)]
    pub steps: Vec<Step>,
}

/// A recipe that does not read or does not hold.
#[derive(Debug, Error)]
pub enum RecipeError {
    /// The file does not read.
    #[error("{path}: {reason}")]
    File {
        /// The file.
        path: PathBuf,
        /// Why.
        reason: String,
    },
    /// The connection text does not read.
    #[error("connection {text}: {reason}")]
    Connection {
        /// The text.
        text: String,
        /// Why.
        reason: String,
    },
    /// A key name is not one of the client's keys.
    #[error("recipe {recipe}: no key is named {key}")]
    Key {
        /// The recipe.
        recipe: String,
        /// The name.
        key: String,
    },
    /// An activity name is not one of the client's activities.
    #[error("recipe {recipe}: no activity is named {activity}")]
    Activity {
        /// The recipe.
        recipe: String,
        /// The name.
        activity: String,
    },
    /// A built recipe that breaks a rule of the format.
    #[error("recipe {recipe}: {reason}")]
    Shape {
        /// The recipe.
        recipe: String,
        /// Why.
        reason: String,
    },
}

/// The key named `name` (its `ClientKey` name).
pub fn key_named(name: &str) -> Option<ClientKey> {
    ALL_KEYS.into_iter().find(|key| format!("{key:?}") == name)
}

/// The name of `key`.
pub fn key_name(key: ClientKey) -> String {
    format!("{key:?}")
}

/// The name of `activity`.
pub const fn activity_name(activity: ClientActivity) -> &'static str {
    match activity {
        ClientActivity::Idle => "idle",
        ClientActivity::Interaction => "interaction",
        ClientActivity::Gathering => "gathering",
        ClientActivity::Crafting => "crafting",
    }
}

/// The activity named `name`.
pub fn activity_named(name: &str) -> Option<ClientActivity> {
    [
        ClientActivity::Idle,
        ClientActivity::Interaction,
        ClientActivity::Gathering,
        ClientActivity::Crafting,
    ]
    .into_iter()
    .find(|activity| activity_name(*activity) == name)
}

/// One frame of a recipe: its controls and its interaction flag.
#[derive(Debug, Clone, PartialEq)]
pub struct RecipeFrame {
    /// The controls.
    pub controls: ClientControls,
    /// Whether the input names an interaction.
    pub interaction: bool,
    /// Whether the input names the bot's emote.
    pub emote: bool,
    /// The target the frame is locked on.
    pub lock: Option<LockTarget>,
}

impl Recipe {
    /// Reads the recipe file `path`.
    ///
    /// # Errors
    ///
    /// Returns [`RecipeError`] when the file does not read, or [`Self::validate`] fails.
    pub fn read(path: &Path) -> Result<Self, RecipeError> {
        let text = std::fs::read_to_string(path).map_err(|error| RecipeError::File {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
        let recipe: Self = toml::from_str(&text).map_err(|error| RecipeError::File {
            path: path.to_path_buf(),
            reason: error.to_string(),
        })?;
        recipe.validate()?;
        Ok(recipe)
    }

    /// The recipe as TOML text.
    ///
    /// # Errors
    ///
    /// Returns [`RecipeError::Shape`] when it does not write.
    pub fn to_toml(&self) -> Result<String, RecipeError> {
        toml::to_string(self).map_err(|error| self.shape(error.to_string()))
    }

    fn shape(&self, reason: String) -> RecipeError {
        RecipeError::Shape {
            recipe: self.name.clone(),
            reason,
        }
    }

    /// The device of the recipe's frames.
    pub const fn device(&self) -> InputDevice {
        if self.pad {
            InputDevice::Pad
        } else {
            InputDevice::Keys
        }
    }

    /// Checks the format: a built recipe has steps, names known keys and activities, its proof
    /// is a retail capture and its connection reads, and its sends follow a frame it has; an
    /// unknown recipe says why.
    ///
    /// # Errors
    ///
    /// Returns the first [`RecipeError`] found.
    pub fn validate(&self) -> Result<(), RecipeError> {
        let has_stretch = !self.proof.ledger.is_empty();
        if self.status.plays() && !has_stretch {
            return Err(self.shape("a built recipe names its retail stretch".to_owned()));
        }
        let mut makes = false;
        for step in &self.steps {
            if let Step::Send {
                type_index,
                made: Some(call),
                ..
            } = step
            {
                makes = true;
                if *type_index != call.type_index() {
                    return Err(self.shape(format!("{call:?} is no message {type_index}")));
                }
            }
        }
        if makes != (self.status == RecipeStatus::Catalog) {
            return Err(self.shape(
                "a catalog recipe, and no other one, makes a message whose shape is not from a retail capture"
                    .to_owned(),
            ));
        }
        if has_stretch {
            self.proof.connection_id()?;
            if !is_retail_capture_path(Path::new(&self.proof.ledger)) {
                return Err(self.shape(format!("{} is not a retail capture", self.proof.ledger)));
            }
        }
        match self.status {
            RecipeStatus::Unknown => {
                if self.unknown.as_deref().is_none_or(str::is_empty) {
                    return Err(self.shape("an unknown recipe says what is missing".to_owned()));
                }
                Ok(())
            }
            RecipeStatus::Built | RecipeStatus::Catalog => {
                let frames = self.frames()?;
                if frames.is_empty() {
                    return Err(self.shape("a built recipe has frames".to_owned()));
                }
                let last = u32::try_from(frames.len() - 1).unwrap_or(u32::MAX);
                for step in &self.steps {
                    if let Step::Send { after_frame, .. } = step
                        && *after_frame > last
                    {
                        return Err(self.shape(format!("a send after frame {after_frame}")));
                    }
                }
                Ok(())
            }
        }
    }

    /// The recipe's frames, one per client frame, at the retail lengths.
    ///
    /// # Errors
    ///
    /// Returns [`RecipeError`] for an unknown key or activity name.
    pub fn frames(&self) -> Result<Vec<RecipeFrame>, RecipeError> {
        let device = self.device();
        let mut frames = Vec::new();
        for step in &self.steps {
            let Step::Frames {
                frames: count,
                keys,
                stick,
                activity,
                interaction,
                emote,
                lock,
                recorded,
                left_out,
                ..
            } = step
            else {
                continue;
            };
            let keys = self.keys_of(keys)?;
            let activity = activity_named(activity).ok_or_else(|| RecipeError::Activity {
                recipe: self.name.clone(),
                activity: activity.clone(),
            })?;
            let mut controls = ClientControls::new(device)
                .with_keys(&keys)
                .with_activity(activity)
                .with_recorded(recorded)
                .with_left_out(left_out);
            controls.stick = *stick;
            for _ in 0..*count {
                frames.push(RecipeFrame {
                    controls: controls.clone(),
                    interaction: *interaction,
                    emote: *emote,
                    lock: *lock,
                });
            }
        }
        Ok(frames)
    }

    /// The keys named `names`.
    fn keys_of(&self, names: &[String]) -> Result<Vec<ClientKey>, RecipeError> {
        names
            .iter()
            .map(|name| {
                key_named(name).ok_or_else(|| RecipeError::Key {
                    recipe: self.name.clone(),
                    key: name.clone(),
                })
            })
            .collect()
    }

    /// The first frame of the recipe that holds a key.
    pub fn first_press(&self) -> Option<usize> {
        let mut at = 0_usize;
        for step in &self.steps {
            if let Step::Frames { frames, keys, .. } = step {
                if !keys.is_empty() {
                    return Some(at);
                }
                at += usize::try_from(*frames).unwrap_or(usize::MAX);
            }
        }
        None
    }

    /// The sends of the recipe: each type, retail record and the frame it follows.
    pub fn sends(&self) -> Vec<(u64, u32, u32)> {
        self.steps
            .iter()
            .filter_map(|step| match step {
                Step::Send {
                    type_index,
                    record,
                    after_frame,
                    ..
                } => Some((*type_index, *record, *after_frame)),
                _ => None,
            })
            .collect()
    }

    /// The calls the recipe makes, each with the retail record it is made from.
    pub fn made(&self) -> impl Iterator<Item = (u32, MadeCall)> {
        self.steps.iter().filter_map(|step| match step {
            Step::Send { record, made, .. } => Some((*record, (*made)?)),
            _ => None,
        })
    }

    /// The call the recipe makes from the retail message at `record`.
    pub fn made_at(&self, record: u32) -> Option<MadeCall> {
        self.made()
            .find(|(of, _)| *of == record)
            .map(|(_, call)| call)
    }
}

/// The recipes of `dir`, by file name.
///
/// # Errors
///
/// Returns the first [`RecipeError`] of a file that does not read or hold.
pub fn read_recipes(dir: &Path) -> Result<Vec<Recipe>, RecipeError> {
    let entries = std::fs::read_dir(dir).map_err(|error| RecipeError::File {
        path: dir.to_path_buf(),
        reason: error.to_string(),
    })?;
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == RECIPE_EXTENSION))
        .collect();
    paths.sort();
    paths.iter().map(|path| Recipe::read(path)).collect()
}

/// The lock target of each frame of a retail stretch: the target its first frame is locked on is
/// held from before, another one is new.
fn lock_targets(reads: &[FrameRead]) -> Vec<Option<LockTarget>> {
    let held = reads.first().and_then(|read| read.frame.lock);
    reads
        .iter()
        .map(|read| {
            read.frame.lock.map(|target| {
                if held == Some(target) {
                    LockTarget::Held
                } else {
                    LockTarget::New
                }
            })
        })
        .collect()
}

/// The steps of a retail stretch: its frame reads run by run (a new run where the keys, the
/// stick, the activity, the interaction flag, the emote flag or the lock target change) and each other client message of
/// `sends` after the last frame at or before its time. No run is marked `stretch`: the author
/// marks the runs a bot may hold longer.
pub fn draft(reads: &[FrameRead], sends: &[ClientSend]) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    let mut send_at = sends.iter().peekable();
    for (index, (read, target)) in reads.iter().zip(lock_targets(reads)).enumerate() {
        let keys: Vec<String> = read
            .controls
            .keys
            .iter()
            .map(|key| key_name(*key))
            .collect();
        let activity = activity_name(read.controls.activity).to_owned();
        let same_run = matches!(steps.last(), Some(Step::Frames {
            keys: run_keys, stick, activity: run_activity, interaction, emote, lock, recorded, left_out, ..
        }) if *run_keys == keys
            && *stick == read.controls.stick
            && *run_activity == activity
            && *interaction == read.frame.interaction
            && *emote == read.frame.emote.is_some()
            && *lock == target
            && *recorded == read.extra
            && *left_out == read.missing);
        if same_run {
            if let Some(Step::Frames { frames, .. }) = steps.last_mut() {
                *frames += 1;
            }
        } else {
            steps.push(Step::Frames {
                frames: 1,
                keys,
                stick: read.controls.stick,
                activity,
                interaction: read.frame.interaction,
                emote: read.frame.emote.is_some(),
                lock: target,
                recorded: read.extra.clone(),
                left_out: read.missing.clone(),
                stretch: false,
            });
        }
        let next_time = reads
            .get(index + 1)
            .map_or(u64::MAX, |next| next.frame.time_ms);
        while let Some(send) = send_at.next_if(|send| send.time_ms < next_time) {
            steps.push(Step::Send {
                type_index: send.type_index,
                record: send.record,
                after_frame: u32::try_from(index).unwrap_or(u32::MAX),
                made: None,
            });
        }
    }
    steps
}

/// The client side of a retail stretch: the frame reads and the other client messages from
/// `from_ms` to `to_ms` of connection `id` of the ledger `bytes`.
///
/// # Errors
///
/// Returns the reason when the ledger does not read.
pub fn retail_stretch(
    bytes: &[u8],
    id: ConnectionId,
    from_ms: u64,
    to_ms: u64,
) -> Result<(Vec<FrameRead>, Vec<ClientSend>), String> {
    let messages = connection_messages(bytes, id).map_err(|error| error.to_string())?;
    let sends = client_sends(&messages.messages);
    let within = |time_ms: u64| (from_ms..=to_ms).contains(&time_ms);
    let reads = read_frames(&frames(&sends))
        .into_iter()
        .filter(|read| within(read.frame.time_ms))
        .collect();
    let others = sends
        .into_iter()
        .filter(|send| {
            send.type_index != RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX
                && !is_answer_type(send.type_index)
                && within(send.time_ms)
        })
        .collect();
    Ok((reads, others))
}

/// The gate of `recipe` against its proof's stretch, read from the captures folder `captures`
/// ([`check`]).
///
/// # Errors
///
/// Returns the reason when the proof's ledger or connection does not read.
pub fn check_against_capture(recipe: &Recipe, captures: &Path) -> Result<Vec<Mismatch>, String> {
    let path = captures.join(&recipe.proof.ledger);
    let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let id = recipe
        .proof
        .connection_id()
        .map_err(|error| error.to_string())?;
    let (reads, mut sends) = retail_stretch(&bytes, id, recipe.proof.from_ms, recipe.proof.to_ms)?;
    // A made call stands in the place of its retail carrier; everything else is retail.
    for send in &mut sends {
        if send.type_index == MADE_CALL_CARRIER
            && let Some(call) = recipe.made_at(send.record)
        {
            send.type_index = call.type_index();
        }
    }
    Ok(check(recipe, &reads, &sends))
}

/// The head of the first input of `recipe`'s retail stretch, read from the captures folder
/// `captures`: the bot's inputs carry it as recorded (its meaning is Unknown).
///
/// # Errors
///
/// Returns the reason when the proof's ledger does not read or its stretch holds no input.
pub fn retail_head(recipe: &Recipe, captures: &Path) -> Result<InputHead, String> {
    let path = captures.join(&recipe.proof.ledger);
    let bytes = std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let id = recipe
        .proof
        .connection_id()
        .map_err(|error| error.to_string())?;
    let messages = connection_messages(&bytes, id).map_err(|error| error.to_string())?;
    let within = recipe.proof.from_ms..=recipe.proof.to_ms;
    client_sends(&messages.messages)
        .into_iter()
        .filter(|send| {
            send.type_index == RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX
                && within.contains(&send.time_ms)
        })
        .find_map(|send| ClientInputMsg::decode(&send.body).ok())
        .map(|input| input.head)
        .ok_or_else(|| format!("recipe {}: no input in its retail stretch", recipe.name))
}

/// Where a recipe of a course is in a recorded bot connection ([`find_played`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Played {
    /// Its frames and messages start at the frame of `time_ms` and equal the recipe.
    At {
        /// The Unix ms of its first frame.
        time_ms: u64,
    },
    /// No start after the recipe before it equals it.
    Missing {
        /// The Unix ms of the start with the fewest differences; `None` when the connection has
        /// too few frames left.
        nearest_ms: Option<u64>,
        /// The differences at that start.
        mismatches: Vec<Mismatch>,
    },
}

/// The recipes `course`, in order, in the frame reads `reads` and the other client messages
/// `sends` of a recorded bot connection (plan step 4 gate): each one is where a stretch of the
/// connection after the one before passes the recipe gate ([`check`]), the messages being those
/// sent from the stretch's first frame to the frame after its last.
pub fn find_played(course: &[&Recipe], reads: &[FrameRead], sends: &[ClientSend]) -> Vec<Played> {
    let mut from = 0_usize;
    let mut played = Vec::with_capacity(course.len());
    for recipe in course {
        let length = recipe.frames().map_or(0, |frames| frames.len());
        let mut nearest: Option<(u64, Vec<Mismatch>)> = None;
        let mut found = None;
        for start in from..=reads.len().saturating_sub(length) {
            let Some(window) = reads.get(start..start + length) else {
                break;
            };
            let first_ms = window.first().map_or(0, |read| read.frame.time_ms);
            let end_ms = reads
                .get(start + length)
                .map_or(u64::MAX, |read| read.frame.time_ms);
            let within: Vec<ClientSend> = sends
                .iter()
                .filter(|send| (first_ms..end_ms).contains(&send.time_ms))
                .cloned()
                .collect();
            let mismatches = check(recipe, window, &within);
            if mismatches.is_empty() {
                found = Some((start, first_ms));
                break;
            }
            if nearest
                .as_ref()
                .is_none_or(|(_, best)| mismatches.len() < best.len())
            {
                nearest = Some((first_ms, mismatches));
            }
        }
        played.push(match found {
            Some((start, time_ms)) => {
                from = start + length;
                Played::At { time_ms }
            }
            None => {
                let (nearest_ms, mismatches) = nearest.unzip();
                Played::Missing {
                    nearest_ms,
                    mismatches: mismatches.unwrap_or_default(),
                }
            }
        });
    }
    played
}

/// One way a recipe differs from its retail stretch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// The frame (from 0), `None` for the whole recipe.
    pub frame: Option<usize>,
    /// What differs.
    pub what: String,
}

/// The gate of one built recipe against the reads of its retail stretch and the other client
/// messages there: the same number of frames; in each frame the same keys, stick, activity and
/// interaction flag; an emote named in the same frames, one emote in the whole stretch; the same
/// lock target, one new one in the whole stretch; the input record the bot writes for the frame holds exactly the retail
/// frame's inputs; the same sends in the same order, each after the same frame within one
/// client frame of the retail gap.
pub fn check(recipe: &Recipe, reads: &[FrameRead], sends: &[ClientSend]) -> Vec<Mismatch> {
    let mut mismatches = Vec::new();
    let whole = |what: String| Mismatch { frame: None, what };
    let frames = match recipe.frames() {
        Ok(frames) => frames,
        Err(error) => return vec![whole(error.to_string())],
    };
    if frames.len() != reads.len() {
        mismatches.push(whole(format!(
            "{} frames, retail {}",
            frames.len(),
            reads.len()
        )));
    }
    let held = match recipe.keys_of(&recipe.held) {
        Ok(held) => held,
        Err(error) => return vec![whole(error.to_string())],
    };
    let mut before = frames.first().map(|frame| {
        ClientControls::new(frame.controls.device)
            .with_keys(&held)
            .with_activity(frame.controls.activity)
    });
    let targets = lock_targets(reads);
    for (index, ((frame, read), target)) in frames.iter().zip(reads).zip(targets).enumerate() {
        let mut differs = |what: String| {
            mismatches.push(Mismatch {
                frame: Some(index),
                what,
            });
        };
        let mut ours = frame.controls.keys.clone();
        let mut retail = read.controls.keys.clone();
        ours.sort_by_key(|key| key_name(*key));
        retail.sort_by_key(|key| key_name(*key));
        if ours != retail {
            differs(format!("keys {ours:?}, retail {retail:?}"));
        }
        if frame.controls.stick != read.controls.stick {
            differs(format!(
                "stick {:?}, retail {:?}",
                frame.controls.stick, read.controls.stick
            ));
        }
        if frame.controls.activity != read.controls.activity {
            differs(format!(
                "activity {:?}, retail {:?}",
                frame.controls.activity, read.controls.activity
            ));
        }
        if frame.interaction != read.frame.interaction {
            differs(format!(
                "interaction {}, retail {}",
                frame.interaction, read.frame.interaction
            ));
        }
        if frame.emote != read.frame.emote.is_some() {
            differs(format!(
                "emote {}, retail {:?}",
                frame.emote, read.frame.emote
            ));
        }
        if frame.lock != target {
            differs(format!("lock {:?}, retail {target:?}", frame.lock));
        }
        let previous = before.replace(frame.controls.clone()).unwrap_or_default();
        let written = inputs_of(&InputRecord::of_controls(
            read.frame.counter,
            &frame.controls,
            &previous,
        ));
        if written != read.frame.inputs {
            differs(format!(
                "inputs {}, retail {}",
                number_list(&written),
                number_list(&read.frame.inputs)
            ));
        }
    }
    let mut emotes: Vec<u32> = reads.iter().filter_map(|read| read.frame.emote).collect();
    emotes.dedup();
    if emotes.len() > ONE_EMOTE {
        mismatches.push(whole(format!("the retail stretch plays emotes {emotes:?}")));
    }
    let held = reads.first().and_then(|read| read.frame.lock);
    let locks: BTreeSet<u64> = reads
        .iter()
        .filter_map(|read| read.frame.lock)
        .filter(|target| held != Some(*target))
        .collect();
    if locks.len() > ONE_LOCK {
        mismatches.push(whole(format!(
            "the retail stretch locks {} new targets",
            locks.len()
        )));
    }
    let ours = recipe.sends();
    let ours_types: Vec<u64> = ours.iter().map(|send| send.0).collect();
    let retail_types: Vec<u64> = sends.iter().map(|send| send.type_index).collect();
    if ours_types != retail_types {
        mismatches.push(whole(format!(
            "sends {ours_types:?}, retail {retail_types:?}"
        )));
    } else {
        for ((_, _, after_frame), send) in ours.iter().zip(sends) {
            if !sent_after_frame(reads, *after_frame, send.time_ms) {
                mismatches.push(whole(format!(
                    "send {} after frame {after_frame}, retail at {} ms",
                    send.type_index, send.time_ms
                )));
            }
        }
    }
    mismatches
}

/// Whether a retail message sent at `time_ms` went out after the retail frame `frame` and before
/// the frame after it: the order of the stream, at any frame rate (the client throttles its
/// frames while a screen is open).
fn sent_after_frame(reads: &[FrameRead], frame: u32, time_ms: u64) -> bool {
    let index = usize::try_from(frame).unwrap_or(usize::MAX);
    let after = reads
        .get(index)
        .is_some_and(|read| read.frame.time_ms <= time_ms);
    let before_next = reads
        .get(index + 1)
        .is_none_or(|next| time_ms < next.frame.time_ms);
    after && before_next
}

/// `numbers` as one short text.
fn number_list(numbers: &[u32]) -> String {
    let mut text = String::new();
    for (index, number) in numbers.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        let _ = write!(text, "{number}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Frame;

    fn frame_of(
        counter: u16,
        time_ms: u64,
        controls: &ClientControls,
        before: &ClientControls,
    ) -> Frame {
        Frame {
            record: u32::from(counter),
            time_ms,
            counter,
            inputs: inputs_of(&InputRecord::of_controls(counter, controls, before)),
            stick: None,
            frame_s: None,
            view: None,
            interaction: false,
            object: None,
            flags: Some(controls.device.record_flags()),
            emote: None,
            lock: None,
        }
    }

    fn jump_stretch() -> Vec<Frame> {
        let rest = ClientControls::new(InputDevice::Keys);
        let jumping = rest.clone().with_keys(&[ClientKey::Jump]);
        vec![
            frame_of(1, 1_000, &rest, &rest),
            frame_of(2, 1_033, &jumping, &rest),
            frame_of(3, 1_066, &jumping, &jumping),
            frame_of(4, 1_100, &rest, &jumping),
        ]
    }

    fn recipe_of(steps: Vec<Step>) -> Recipe {
        Recipe {
            name: "jump".to_owned(),
            action: "jump".to_owned(),
            status: RecipeStatus::Built,
            unknown: None,
            pad: false,
            held: Vec::new(),
            proof: Proof {
                ledger: "own/a/ledger.bin".to_owned(),
                connection: "1:0".to_owned(),
                from_ms: 1_000,
                to_ms: 1_100,
                functions: Vec::new(),
                note: String::new(),
            },
            steps,
        }
    }

    #[test]
    fn a_draft_of_a_stretch_passes_its_own_gate_and_reads_back() {
        let reads = read_frames(&jump_stretch());
        let sends = vec![ClientSend {
            record: 9,
            time_ms: 1_070,
            channel: 0,
            reliable: true,
            type_index: 1938,
            body: Vec::new(),
            payload: Vec::new(),
        }];
        let recipe = recipe_of(draft(&reads, &sends));
        assert_eq!(recipe.frames().expect("frames").len(), 4);
        assert_eq!(recipe.sends(), vec![(1938, 9, 2)]);
        assert!(recipe.validate().is_ok());
        assert_eq!(check(&recipe, &reads, &sends), Vec::new());
        let text = recipe.to_toml().expect("toml");
        let back: Recipe = toml::from_str(&text).expect("reads back");
        assert_eq!(back, recipe);
    }

    #[test]
    fn a_send_after_another_frame_fails_the_gate_at_any_frame_rate() {
        let reads = read_frames(&jump_stretch());
        let respawn = |time_ms| ClientSend {
            record: 9,
            time_ms,
            channel: 0,
            reliable: true,
            type_index: 1938,
            body: Vec::new(),
            payload: Vec::new(),
        };
        let recipe = recipe_of(draft(&reads, &[respawn(1_070)]));
        assert_eq!(check(&recipe, &reads, &[respawn(1_099)]), Vec::new());
        assert_eq!(check(&recipe, &reads, &[respawn(1_100)]).len(), 1);
        assert_eq!(check(&recipe, &reads, &[respawn(1_065)]).len(), 1);
    }

    #[test]
    fn a_stretch_that_starts_in_a_run_passes_with_the_held_key_only() {
        let still = ClientControls::new(InputDevice::Keys);
        let run = still.clone().with_keys(&[ClientKey::Forward]);
        // the stretch starts after the frame that presses the key
        let reads = read_frames(&[
            frame_of(1, 1_000, &run, &still),
            frame_of(2, 1_033, &run, &run),
        ])
        .split_off(1);
        let mut recipe = recipe_of(draft(&reads, &[]));
        assert_eq!(check(&recipe, &reads, &[]).len(), 1);
        recipe.held = vec![key_name(ClientKey::Forward)];
        assert_eq!(check(&recipe, &reads, &[]), Vec::new());
        recipe.held = vec!["NoKey".to_owned()];
        assert_eq!(check(&recipe, &reads, &[]).len(), 1);
    }

    #[test]
    fn a_left_out_input_is_drafted_and_played_as_retail_left_it_out() {
        let rest = ClientControls::new(InputDevice::Keys);
        let after_respawn = rest
            .clone()
            .with_left_out(&nw_messages::client_keys::AT_REST);
        let frames = vec![
            frame_of(1, 1_000, &rest, &rest),
            frame_of(2, 1_033, &after_respawn, &rest),
        ];
        let reads = read_frames(&frames);
        let recipe = recipe_of(draft(&reads, &[]));
        assert_eq!(check(&recipe, &reads, &[]), Vec::new());
        assert_eq!(
            recipe.frames().expect("frames")[1].controls.left_out.len(),
            4
        );
    }

    #[test]
    fn a_played_course_is_found_in_order_in_a_recorded_connection() {
        let rest = ClientControls::new(InputDevice::Keys);
        let jumping = rest.clone().with_keys(&[ClientKey::Jump]);
        let jump = recipe_of(draft(&read_frames(&jump_stretch()), &[]));
        let recorded = vec![
            frame_of(1, 900, &rest, &rest),
            frame_of(2, 933, &rest, &rest),
            frame_of(3, 966, &rest, &rest),
            frame_of(4, 1_000, &jumping, &rest),
            frame_of(5, 1_033, &jumping, &jumping),
            frame_of(6, 1_066, &rest, &jumping),
            frame_of(7, 1_100, &rest, &rest),
        ];
        let reads = read_frames(&recorded);
        let played = find_played(&[&jump, &jump], &reads, &[]);
        assert_eq!(played[0], Played::At { time_ms: 966 });
        assert!(matches!(played[1], Played::Missing { .. }), "{played:?}");
    }

    #[test]
    fn the_gate_holds_the_emote_frames_against_retail_and_allows_one_emote() {
        const DANCE: u32 = 2_999_674_720;
        const WAVE: u32 = 7;
        let with_emotes = |emotes: [Option<u32>; 4]| {
            let mut frames = jump_stretch();
            for (frame, emote) in frames.iter_mut().zip(emotes) {
                frame.emote = emote;
            }
            read_frames(&frames)
        };
        let reads = with_emotes([None, Some(DANCE), Some(DANCE), None]);
        let recipe = recipe_of(draft(&reads, &[]));
        let flags: Vec<bool> = recipe
            .frames()
            .expect("frames")
            .iter()
            .map(|frame| frame.emote)
            .collect();
        assert_eq!(flags, [false, true, true, false]);
        assert_eq!(check(&recipe, &reads, &[]), Vec::new());
        let longer = with_emotes([None, Some(DANCE), Some(DANCE), Some(DANCE)]);
        assert_eq!(check(&recipe, &longer, &[])[0].frame, Some(3));
        let two = with_emotes([None, Some(DANCE), Some(WAVE), None]);
        assert_eq!(check(&recipe, &two, &[]).len(), 1);
    }

    #[test]
    fn the_gate_holds_the_lock_target_against_retail_and_allows_one_new_target() {
        let with_locks = |locks: [Option<u64>; 4]| {
            let mut frames = jump_stretch();
            for (frame, lock) in frames.iter_mut().zip(locks) {
                frame.lock = lock;
            }
            read_frames(&frames)
        };
        let reads = with_locks([Some(1), Some(1), Some(2), None]);
        let recipe = recipe_of(draft(&reads, &[]));
        let targets: Vec<Option<LockTarget>> = recipe
            .frames()
            .expect("frames")
            .iter()
            .map(|frame| frame.lock)
            .collect();
        assert_eq!(
            targets,
            [
                Some(LockTarget::Held),
                Some(LockTarget::Held),
                Some(LockTarget::New),
                None
            ]
        );
        assert_eq!(check(&recipe, &reads, &[]), Vec::new());
        let kept = with_locks([Some(1), Some(1), Some(1), None]);
        assert_eq!(check(&recipe, &kept, &[])[0].frame, Some(2));
        let two = with_locks([None, Some(1), Some(2), None]);
        let drafted = recipe_of(draft(&two, &[]));
        assert_eq!(check(&drafted, &two, &[]).len(), 1);
    }

    #[test]
    fn the_gate_names_a_frame_whose_keys_differ() {
        let reads = read_frames(&jump_stretch());
        let mut steps = draft(&reads, &[]);
        if let Some(Step::Frames { keys, .. }) = steps.get_mut(1) {
            *keys = vec![key_name(ClientKey::Dodge)];
        }
        let mismatches = check(&recipe_of(steps), &reads, &[]);
        assert!(mismatches.iter().any(|mismatch| mismatch.frame == Some(1)));
    }

    #[test]
    fn a_recipe_of_a_non_retail_capture_or_an_unknown_without_reason_is_refused() {
        let mut recipe = recipe_of(Vec::new());
        recipe.proof.ledger = "Not Retail Captures/a/ledger.bin".to_owned();
        assert!(recipe.validate().is_err());
        let mut unknown = recipe_of(Vec::new());
        unknown.status = RecipeStatus::Unknown;
        assert!(unknown.validate().is_err());
        unknown.unknown = Some("no capture of the action".to_owned());
        assert!(unknown.validate().is_ok());
    }

    /// Only the three repair calls may have a shape that no capture shows, and only in a recipe
    /// that says so.
    #[test]
    fn only_a_catalog_recipe_makes_its_own_repair_call() {
        let with = |type_index, made| {
            let mut recipe = recipe_of(vec![
                Step::Frames {
                    frames: 1,
                    keys: Vec::new(),
                    stick: None,
                    activity: idle_name(),
                    interaction: false,
                    emote: false,
                    lock: None,
                    recorded: Vec::new(),
                    left_out: Vec::new(),
                    stretch: false,
                },
                Step::Send {
                    type_index,
                    record: 9,
                    after_frame: 0,
                    made,
                },
            ]);
            recipe.status = RecipeStatus::Catalog;
            recipe
        };
        let kit = Some(MadeCall::RepairWithKit);
        let repair = with(item_repair::INITIATE_REPAIR_TYPE_INDEX, kit);
        assert!(repair.validate().is_ok());
        assert_eq!(repair.made_at(9), kit);
        assert!(with(MADE_CALL_CARRIER, kit).validate().is_err());
        assert!(with(MADE_CALL_CARRIER, None).validate().is_err());
        let mut built = repair;
        built.status = RecipeStatus::Built;
        assert!(built.validate().is_err());
    }

    #[test]
    fn every_key_has_a_name_that_reads_back() {
        for key in ALL_KEYS {
            assert_eq!(key_named(&key_name(key)), Some(key));
        }
    }
}
