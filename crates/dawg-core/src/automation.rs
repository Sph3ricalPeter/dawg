//! Parameter automation: curves on the timeline that move a control.
//!
//! An [`AutoLane`] is a timeline row of [`AutoClip`]s. It is not a track: it
//! has no channel, strip or meter. A clip drives one control (its
//! [`Target`]) along a curve of [`AutoPoint`]s, whose values are the
//! control's travel, 0 to 1 as its knob turns; [`FieldInfo::value`] maps
//! travel to real units, for curves and knobs alike.
//!
//! What a control's value is at a timeline frame depends on the project and
//! that frame alone ([`AutoCurve::at`]), never on what played before, so
//! playback from anywhere and every export agree:
//!
//! 1. A clip for it covers the frame: that clip's curve. Of several, the
//!    one that starts last; of those, the one on the higher lane; then the
//!    lower id.
//! 2. Else one ended at or before the frame: the end value of the one that
//!    ended last.
//! 3. Else the control's own value.
//!
//! Clips on a lane that is off don't count. [`Automation`] is all this
//! worked out in advance, off the audio thread, one per snapshot of the
//! project. `follow.rs` is the audio thread's side.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::command::{CommandError, MAX_SEND_DB, MAX_TRACK_DB, MIN_CLIP, MIN_GAIN_DB};
use crate::device::{Device, DeviceKind, DeviceParams, FieldInfo};
use crate::follow::MAX_OVERRIDES;
use crate::fx::{Scale, Unit};
use crate::history::device_names;
use crate::model::{Project, Track, MASTER, MAX_TAIL_SECONDS};

/// How long a hold's or a stair's jump takes, seconds: a straight slope, so
/// a step in a curve never clicks.
pub const JUMP_SECONDS: f64 = 0.02;

/// [`JUMP_SECONDS`] in whole frames at `rate`.
pub fn jump_frames(rate: u32) -> f64 {
    (JUMP_SECONDS * rate as f64).round()
}

/// How sharply a tension of 1 bends: see [`bend`].
pub const TENSION: f64 = 12.0;
/// Fewest and most stairs in a segment.
pub const MIN_STEPS: u8 = 2;
pub const MAX_STEPS: u8 = 32;

/// How a curve goes from one point to the next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoShape {
    /// One bend, set by the tension: a straight line at 0.
    #[default]
    Curve,
    /// Eases out of one point and into the next, harder with more tension.
    S,
    /// Stays at the left point's value, then jumps.
    Hold,
    /// `steps` equal steps from one value to the other.
    Stairs,
}

impl AutoShape {
    /// Goes in jumps rather than all along the segment.
    pub(crate) fn jumps(self) -> bool {
        matches!(self, AutoShape::Hold | AutoShape::Stairs)
    }
}

/// One point of an automation curve, and the segment that follows it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoPoint {
    /// Frames from the start of the curve.
    pub at: u64,
    /// The control's travel, 0 to 1.
    pub value: f64,
    /// -1 to 1, for the segment that follows; 0 is straight.
    #[serde(default)]
    pub tension: f64,
    #[serde(default)]
    pub shape: AutoShape,
    /// Stairs in the segment, 2 to 32.
    #[serde(default = "default_steps")]
    pub steps: u8,
}

pub(crate) fn default_steps() -> u8 {
    4
}

impl AutoPoint {
    pub fn new(at: u64, value: f64) -> AutoPoint {
        AutoPoint {
            at,
            value,
            tension: 0.0,
            shape: AutoShape::Curve,
            steps: default_steps(),
        }
    }
}

/// What a clip drives. In JSON: `{"type": "device_param", "device": 5,
/// "param": "mix"}`, `{"type": "volume", "channel": 0}` and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Target {
    /// A device's control, by its key in the kind's fields.
    DeviceParam {
        device: u64,
        param: ParamKey,
    },
    /// A device's power.
    DeviceOn {
        device: u64,
    },
    /// A channel's volume; [`MASTER`] is the master's.
    Volume {
        channel: u64,
    },
    Pan {
        channel: u64,
    },
    /// The level of the send from channel `from` to `to`.
    Send {
        from: u64,
        to: u64,
    },
}

/// The key of a control some device kind has: "cutoffHz". One of the
/// engine's own names, so a target is copied freely, on the audio thread
/// too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParamKey(&'static str);

impl ParamKey {
    pub fn new(key: &str) -> Option<ParamKey> {
        DeviceKind::ALL
            .iter()
            .flat_map(|k| k.fields())
            .find(|f| f.key == key)
            .map(|f| ParamKey(f.key))
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }
}

impl Serialize for ParamKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0)
    }
}

impl<'de> Deserialize<'de> for ParamKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let key = String::deserialize(d)?;
        ParamKey::new(&key)
            .ok_or_else(|| serde::de::Error::custom(format!("no device has a control {key:?}")))
    }
}

/// A clip of automation on a lane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoClip {
    /// Stable id, unique in the project.
    pub id: u64,
    /// Timeline frames, as an audio clip's.
    pub start: u64,
    pub length: u64,
    /// Frames trimmed off the left of the curve.
    #[serde(default)]
    pub offset: u64,
    pub target: Target,
    /// Sorted by `at`; at least one.
    #[serde(with = "points")]
    pub points: Arc<[AutoPoint]>,
}

mod points {
    use super::*;

    pub fn serialize<S: Serializer>(p: &Arc<[AutoPoint]>, s: S) -> Result<S::Ok, S::Error> {
        p[..].serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<[AutoPoint]>, D::Error> {
        Ok(Vec::<AutoPoint>::deserialize(d)?.into())
    }
}

impl AutoClip {
    pub fn end(&self) -> u64 {
        self.start + self.length
    }

    fn overlaps(&self, start: u64, length: u64) -> bool {
        self.start < start + length && start < self.end()
    }
}

/// A timeline row of automation clips. No two of them overlap.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoLane {
    /// Stable id, unique in the project.
    pub id: u64,
    #[serde(default = "default_name")]
    pub name: String,
    /// Off, none of its clips do anything.
    #[serde(default = "yes")]
    pub on: bool,
    /// The track it sits under; `None` is the bottom of the timeline.
    #[serde(default)]
    pub under: Option<u64>,
    #[serde(default)]
    pub clips: Vec<AutoClip>,
}

fn yes() -> bool {
    true
}

fn default_name() -> String {
    "Automation".into()
}

// ---- Curves ----

/// How far a bent segment has come at `t` (0 to 1) of its length:
/// `(e^(a t) - 1) / (e^a - 1)` with `a = 12 c`. A tension `c` of 0 is a
/// straight line; above 0 it starts slowly and ends fast, below 0 the other
/// way round: `bend(t, -c) = 1 - bend(1 - t, c)`.
pub fn bend(t: f64, c: f64) -> f64 {
    let a = TENSION * c;
    if a.abs() < 1e-6 {
        t
    } else {
        (a * t).exp_m1() / a.exp_m1()
    }
}

/// How far a jump is at `into` frames of a tread `whole` frames long: 0,
/// then a straight slope over the last `slope` frames.
fn jump(into: f64, whole: f64, slope: f64) -> f64 {
    if slope <= 0.0 {
        return 0.0;
    }
    ((into - (whole - slope)) / slope).clamp(0.0, 1.0)
}

/// How far a segment `len` frames long has come from its first point's value
/// (0) to the next one's (1), `into` frames in: the `y` of [`curve_at`],
/// shared with clip volume envelopes. Real-time safe.
pub(crate) fn rise(
    shape: AutoShape,
    tension: f64,
    steps: u8,
    into: f64,
    len: f64,
    slope: f64,
) -> f64 {
    let t = into / len;
    match shape {
        AutoShape::Curve => bend(t, tension),
        AutoShape::S => {
            let k = 3.0 * 4f64.powf(tension) / TENSION;
            if t < 0.5 {
                0.5 * bend(2.0 * t, k)
            } else {
                1.0 - 0.5 * bend(2.0 - 2.0 * t, k)
            }
        }
        AutoShape::Hold => jump(into, len, slope.min(len)),
        AutoShape::Stairs => {
            let n = steps.clamp(MIN_STEPS, MAX_STEPS) as f64;
            let tread = len / n;
            let at = (into / tread).floor().min(n - 1.0);
            (at + jump(into - at * tread, tread, slope.min(tread / 2.0))) / n
        }
    }
}

/// The curve through `points` (sorted by `at`) at `x` frames from its
/// start, as travel. `slope` is how long a jump takes, in frames:
/// [`JUMP_SECONDS`] at the project's rate. NaN for no points.
///
/// Before the first point and from the last on it is flat. Between point
/// `a` and the next, `b`, with `t` = 0 to 1 along the way, it is
/// `a.value + (b.value - a.value) * y`, where `y` is, by `a.shape`:
///
/// - `Curve`: [`bend`]`(t, a.tension)`.
/// - `S`: two mirrored halves, `bend(2t, k) / 2` and, from the middle,
///   `1 - bend(2 - 2t, k) / 2`, with `12 k = 3 * 4^tension`: gentle at -1,
///   hard at 1.
/// - `Hold`: 0, then a straight slope to 1 over the last `slope` frames (or
///   the whole segment, if shorter), arriving at `b`.
/// - `Stairs`: `a.steps` equal treads, the first at `a`'s value; each ends
///   in a slope up to the next, the last to `b`'s, over `slope` frames or
///   half the tread, if shorter.
///
/// `tests/automation_vectors.json` pins it down for the UI's copy.
/// Real-time safe.
pub fn curve_at(points: &[AutoPoint], x: f64, slope: f64) -> f64 {
    let k = points.partition_point(|p| p.at as f64 <= x);
    let Some(b) = points.get(k) else {
        return points.last().map_or(f64::NAN, |p| p.value);
    };
    if k == 0 {
        return b.value;
    }
    let a = &points[k - 1];
    let len = (b.at - a.at) as f64;
    let into = x - a.at as f64;
    let y = rise(a.shape, a.tension, a.steps, into, len, slope);
    a.value + (b.value - a.value) * y
}

/// `points` sorted and in range, for a clip to hold.
pub(crate) fn clean_points(points: &[AutoPoint]) -> Result<Arc<[AutoPoint]>, CommandError> {
    if points.is_empty() {
        return Err(CommandError("an automation curve needs a point".into()));
    }
    let mut v = points.to_vec();
    for p in &mut v {
        if !p.value.is_finite() || !p.tension.is_finite() {
            return Err(CommandError(
                "an automation point's value and tension must be numbers".into(),
            ));
        }
        p.value = p.value.clamp(0.0, 1.0);
        p.tension = p.tension.clamp(-1.0, 1.0);
        p.steps = p.steps.clamp(MIN_STEPS, MAX_STEPS);
    }
    v.sort_by_key(|p| p.at);
    Ok(v.into())
}

// ---- Controls ----

/// A channel's (and the master's) volume.
pub const VOLUME: FieldInfo = FieldInfo {
    name: "Volume",
    key: "volume",
    unit: Unit::Db,
    min: MIN_GAIN_DB,
    max: MAX_TRACK_DB,
    scale: Scale::Volume,
    automatable: true,
};
pub const PAN: FieldInfo = FieldInfo {
    name: "Pan",
    key: "pan",
    unit: Unit::Pan,
    min: -1.0,
    max: 1.0,
    scale: Scale::Linear,
    automatable: true,
};
/// A send's level.
pub const SEND: FieldInfo = FieldInfo {
    name: "Send",
    key: "send",
    unit: Unit::Db,
    min: MIN_GAIN_DB,
    max: MAX_SEND_DB,
    scale: Scale::Volume,
    automatable: true,
};
/// A device's power.
pub const POWER: FieldInfo = FieldInfo {
    name: "Power",
    key: "on",
    unit: Unit::Flag,
    min: 0.0,
    max: 1.0,
    scale: Scale::Stepped,
    automatable: true,
};

/// A control as the UI and agents read it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlInfo {
    pub key: &'static str,
    pub name: &'static str,
    /// "db", "db_span", "ms", "seconds", "hz", "percent" (0 to 1), "ratio",
    /// "number", "resonance", "flag", "choice" or "pan".
    pub unit: &'static str,
    /// Real units; for a choice, places in `choices`.
    pub min: f32,
    pub max: f32,
    pub scale: Scale,
    pub automatable: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<ChoiceInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChoiceInfo {
    /// As the device's params have it.
    pub value: serde_json::Value,
    pub name: &'static str,
}

impl From<FieldInfo> for ControlInfo {
    fn from(f: FieldInfo) -> Self {
        let (unit, choices) = match f.unit {
            Unit::Db => ("db", &[][..]),
            Unit::DbSpan => ("db_span", &[][..]),
            Unit::Ms => ("ms", &[][..]),
            Unit::Seconds => ("seconds", &[][..]),
            Unit::Hz => ("hz", &[][..]),
            Unit::Percent => ("percent", &[][..]),
            Unit::Ratio => ("ratio", &[][..]),
            Unit::Number => ("number", &[][..]),
            Unit::Resonance => ("resonance", &[][..]),
            Unit::Flag => ("flag", &[][..]),
            Unit::Pan => ("pan", &[][..]),
            Unit::Choice(all) => ("choice", all),
        };
        ControlInfo {
            key: f.key,
            name: f.name,
            unit,
            min: f.min,
            max: f.max,
            scale: f.scale,
            automatable: f.automatable,
            choices: choices
                .iter()
                .map(|c| ChoiceInfo {
                    value: serde_json::from_str(c.json).unwrap_or_default(),
                    name: c.name,
                })
                .collect(),
        }
    }
}

/// Every control there is.
#[derive(Debug, Clone, Serialize)]
pub struct ControlTable {
    /// By device kind, in menu order. An EQ's bands are a list, not fixed
    /// controls, so it has none.
    pub devices: Vec<KindControls>,
    pub volume: ControlInfo,
    pub pan: ControlInfo,
    pub send: ControlInfo,
    /// Any device's power.
    pub power: ControlInfo,
}

#[derive(Debug, Clone, Serialize)]
pub struct KindControls {
    pub kind: DeviceKind,
    pub controls: Vec<ControlInfo>,
}

/// The engine's table of controls, which knobs, curves and tool docs share.
pub fn control_table() -> ControlTable {
    ControlTable {
        devices: DeviceKind::ALL
            .iter()
            .map(|&kind| KindControls {
                kind,
                controls: kind.fields().into_iter().map(Into::into).collect(),
            })
            .collect(),
        volume: VOLUME.into(),
        pan: PAN.into(),
        send: SEND.into(),
        power: POWER.into(),
    }
}

/// An automated control turned by hand: its curve does nothing until it is
/// given back.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Override {
    pub target: Target,
    /// In the control's real units, dB for a level; 0 or 1 for a switch, the
    /// place in the list for a choice.
    pub value: f32,
}

/// The controls held by hand in an open session. Part of how it is being
/// listened to, not of the project: never saved, undone or exported.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overrides(Vec<Override>);

impl Overrides {
    pub fn list(&self) -> &[Override] {
        &self.0
    }

    /// Holds a control at `value`. One that nothing automates is left
    /// alone: it plays its own value anyway.
    pub fn set(&mut self, p: &Project, target: Target, value: f32) -> Result<(), CommandError> {
        let info = p.control(target)?;
        if !value.is_finite() {
            return err("a value must be a number");
        }
        let value = value.clamp(info.min, info.max);
        if p.automation_of(target).next().is_none() {
            return Ok(());
        }
        let at = self.0.iter().position(|o| o.target == target);
        match at {
            Some(i) => self.0[i].value = value,
            None if self.0.len() == MAX_OVERRIDES => {
                return err(format!(
                    "{MAX_OVERRIDES} controls are held already: give some back to automation"
                ));
            }
            None => self.0.push(Override { target, value }),
        }
        Ok(())
    }

    /// Gives a control, or every one, back to its curve.
    pub fn release(&mut self, target: Option<Target>) {
        self.0.retain(|o| target.is_some_and(|t| t != o.target));
    }

    /// Lets go of the controls that `p` doesn't automate any more.
    pub fn prune(&mut self, p: &Project) {
        self.0
            .retain(|o| p.automation_of(o.target).next().is_some());
    }

    /// Each control and how far along its travel it is held, for the player.
    pub fn travels(&self, p: &Project) -> Vec<(Target, f64)> {
        let travel = |o: &Override| Some((o.target, p.control(o.target).ok()?.travel(o.value)));
        self.0.iter().filter_map(travel).collect()
    }
}

impl Project {
    /// A device and the channel it's on.
    fn find_device(&self, id: u64) -> Option<(u64, &Device)> {
        self.devices().find(|(_, d)| d.id == id)
    }

    /// The control `target` names, if it is in the project.
    fn control_info(&self, target: Target) -> Option<FieldInfo> {
        match target {
            Target::DeviceParam { device, param } => self
                .find_device(device)?
                .1
                .kind()
                .fields()
                .into_iter()
                .find(|f| f.key == param.0),
            Target::DeviceOn { device } => self.find_device(device).map(|_| POWER),
            Target::Volume { channel } => {
                (channel == MASTER || self.track(channel).is_some()).then_some(VOLUME)
            }
            Target::Pan { channel } => self.track(channel).map(|_| PAN),
            Target::Send { from, to } => self
                .track(from)?
                .sends
                .iter()
                .any(|s| s.to == to)
                .then_some(SEND),
        }
    }

    /// The control `target` names, or why it can't be automated.
    pub fn control(&self, target: Target) -> Result<FieldInfo, CommandError> {
        let Some(info) = self.control_info(target) else {
            return Err(CommandError(match target {
                Target::DeviceParam { device, param } => match self.find_device(device) {
                    Some((_, d)) => {
                        format!("a {} has no control {:?}", d.kind().name(), param.0)
                    }
                    None => format!("no device {device}"),
                },
                Target::DeviceOn { device } => format!("no device {device}"),
                Target::Pan { channel: MASTER } => "the master has no pan".into(),
                Target::Volume { channel } | Target::Pan { channel } => {
                    format!("no track {channel}")
                }
                Target::Send { from, to } => format!("channel {from} doesn't send to {to}"),
            }));
        };
        if !info.automatable {
            return Err(CommandError(format!("{} can't be automated", info.name)));
        }
        Ok(info)
    }

    /// The channel a target is on.
    pub fn target_channel(&self, target: Target) -> Option<u64> {
        match target {
            Target::DeviceParam { device, .. } | Target::DeviceOn { device } => {
                self.find_device(device).map(|(c, _)| c)
            }
            Target::Volume { channel } | Target::Pan { channel } => Some(channel),
            Target::Send { from, .. } => Some(from),
        }
    }

    /// The control's own value in real units (dB for a level): what it has
    /// before its first clip.
    pub fn own_value(&self, target: Target) -> Option<f32> {
        let db = crate::command::gain_to_db;
        Some(match target {
            Target::DeviceParam { device, param } => {
                let (_, d) = self.find_device(device)?;
                let i = d.kind().fields().iter().position(|f| f.key == param.0)?;
                d.params().field(i)
            }
            Target::DeviceOn { device } => {
                let on = self.find_device(device)?.1.on;
                if on {
                    1.0
                } else {
                    0.0
                }
            }
            Target::Volume { .. } | Target::Send { .. } => db(self.own_gain(target)?),
            Target::Pan { channel } => self.track(channel)?.pan,
        })
    }

    fn own_gain(&self, target: Target) -> Option<f32> {
        match target {
            Target::Volume { channel: MASTER } => Some(self.master_gain),
            Target::Volume { channel } => Some(self.track(channel)?.gain),
            Target::Send { from, to } => self
                .track(from)?
                .sends
                .iter()
                .find(|s| s.to == to)
                .map(|s| s.gain),
            _ => None,
        }
    }

    /// Where the control's own value sits on its travel.
    pub fn own_travel(&self, target: Target) -> Option<f64> {
        let info = self.control_info(target)?;
        Some(match self.own_gain(target) {
            Some(g) => info.travel_of_gain(g as f64),
            None => info.travel(self.own_value(target)?),
        })
    }

    /// What `target` is called on its channel: `["Reverb", "Mix"]`,
    /// `["Volume"]`, `["Send to Bus"]`.
    pub fn target_name(&self, target: Target) -> Option<Vec<String>> {
        let info = self.control_info(target)?;
        let device = |id: u64| {
            let (c, _) = self.find_device(id)?;
            let chain = if c == MASTER {
                &self.master_chain
            } else {
                &self.track(c)?.chain
            };
            let i = chain.iter().position(|d| d.id == id)?;
            device_names(chain).into_iter().nth(i)
        };
        Some(match target {
            Target::DeviceParam { device: d, .. } | Target::DeviceOn { device: d } => {
                vec![device(d)?, info.name.into()]
            }
            Target::Send { to: MASTER, .. } => vec!["Send to Master".into()],
            Target::Send { to, .. } => vec![format!("Send to {}", self.track(to)?.name)],
            _ => vec![info.name.into()],
        })
    }

    /// `target` in full: "C2 Pad · Reverb · Mix".
    pub fn target_label(&self, target: Target) -> Option<String> {
        let name = self.target_name(target)?.join(" · ");
        Some(match self.target_channel(target)? {
            MASTER => format!("Master · {name}"),
            c => {
                let i = self.channel(c)?;
                format!("C{} {} · {name}", i + 1, self.tracks[i].name)
            }
        })
    }

    /// Every automation clip, with its lane.
    pub fn automation_clips(&self) -> impl Iterator<Item = (&AutoLane, &AutoClip)> {
        self.automation_lanes
            .iter()
            .flat_map(|l| l.clips.iter().map(move |c| (l, c)))
    }

    /// The clips that drive `target`, lanes that are off aside.
    pub fn automation_of(&self, target: Target) -> impl Iterator<Item = &AutoClip> {
        self.automation_clips()
            .filter(move |(l, c)| l.on && c.target == target)
            .map(|(_, c)| c)
    }

    /// The track a lane is shown under: `None` is the bottom, where a lane
    /// under a channel with no timeline lane of its own goes too.
    fn anchor(&self, under: Option<u64>) -> Option<u64> {
        under.filter(|&id| self.track(id).is_some_and(|t| t.lane))
    }

    /// The lanes from the top of the timeline down.
    pub fn lanes_in_order(&self) -> Vec<&AutoLane> {
        let mut v: Vec<&AutoLane> = self.automation_lanes.iter().collect();
        v.sort_by_key(|l| {
            self.anchor(l.under)
                .and_then(|id| self.channel(id))
                .unwrap_or(usize::MAX)
        });
        v
    }

    /// The project's automation, worked out; `None` when it has none.
    /// Works it out at the first call, which allocates: call it (or
    /// [`Project::prepare`]) before the audio thread sees the project.
    pub(crate) fn automation(&self) -> Option<&Automation> {
        if self.automation_lanes.is_empty() {
            return None;
        }
        self.worked_out
            .0
            .get_or_init(|| Automation::of(self).map(Box::new))
            .as_deref()
    }

    /// Where automation puts `target` at timeline frame `t`, as travel;
    /// `None` when it has its own value there (no clip has started, or none
    /// drives it).
    pub fn automated_travel(&self, target: Target, t: u64) -> Option<f64> {
        self.automation()?.curve(target)?.at(t)
    }

    /// Works out what the audio thread needs from the project, so that it
    /// never has to. The player's handle does this to every snapshot.
    pub fn prepare(&self) {
        self.automation();
    }
}

// ---- What the audio thread reads ----

/// [`Automation`], kept with its snapshot. A clone of the project starts
/// without: it is about to be changed, or rendered on its own.
#[derive(Default)]
pub(crate) struct WorkedOut(std::sync::OnceLock<Option<Box<Automation>>>);

impl Clone for WorkedOut {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for WorkedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkedOut")
    }
}

/// A project's automation, sorted for the audio thread.
pub(crate) struct Automation {
    /// One per automated control, sorted by target.
    curves: Vec<AutoCurve>,
    /// One per device with automated settings, sorted by id.
    devices: Vec<AutoDevice>,
    /// [`Project::tail_frames`] with it.
    tail: u64,
}

/// One control's clips.
pub(crate) struct AutoCurve {
    pub target: Target,
    pub info: FieldInfo,
    clips: Vec<AutoClip>,
    /// What decides from each frame on, sorted by frame.
    pieces: Vec<(u64, Piece)>,
    /// Frames a jump takes.
    slope: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Piece {
    /// The curve of this clip.
    Clip(usize),
    /// The end value of the clip that ended last.
    Held(f64),
}

/// A device with automated settings.
pub(crate) struct AutoDevice {
    pub id: u64,
    /// Which of the kind's fields are automated, and by which curve.
    pub fields: Vec<(usize, usize)>,
    /// A spare of the settings for the audio thread to write the automated
    /// ones into. Only the thread rendering this snapshot takes it, so it
    /// is never waited for: an offline render works on a clone.
    pub spare: Mutex<DeviceParams>,
    /// The longest it rings on, seconds, wherever the curves go.
    pub tail: f64,
}

impl AutoCurve {
    /// The control's travel at timeline frame `t`; `None` before its first
    /// clip, where it has its own value. Real-time safe.
    pub fn at(&self, t: u64) -> Option<f64> {
        let k = self.pieces.partition_point(|p| p.0 <= t);
        match self.pieces[..k].last()?.1 {
            Piece::Clip(i) => Some(self.of_clip(&self.clips[i], t)),
            Piece::Held(v) => Some(v),
        }
    }

    fn of_clip(&self, c: &AutoClip, t: u64) -> f64 {
        curve_at(&c.points, (c.offset + (t - c.start)) as f64, self.slope)
    }

    /// Same values at every frame. Real-time safe.
    pub fn same(&self, other: &AutoCurve) -> bool {
        self.info.min == other.info.min
            && self.info.max == other.info.max
            && self.pieces == other.pieces
            && self.clips.len() == other.clips.len()
            && self.clips.iter().zip(&other.clips).all(|(a, b)| {
                a.start == b.start
                    && a.length == b.length
                    && a.offset == b.offset
                    && (Arc::ptr_eq(&a.points, &b.points) || a.points == b.points)
            })
    }

    /// The lowest and highest travel the control reaches, given its `own`.
    fn reach(&self, own: f64) -> (f64, f64) {
        let mut seen: Vec<f64> = Vec::new();
        if self.clips.iter().all(|c| c.start > 0) {
            seen.push(own);
        }
        for c in &self.clips {
            seen.push(self.of_clip(c, c.start));
            seen.push(self.of_clip(c, c.end()));
            let shown = c.offset..c.offset + c.length;
            seen.extend(
                c.points
                    .iter()
                    .filter(|p| shown.contains(&p.at))
                    .map(|p| p.value),
            );
        }
        // Between points a curve never leaves their values.
        (
            seen.iter().copied().fold(1.0, f64::min),
            seen.iter().copied().fold(0.0, f64::max),
        )
    }
}

impl Automation {
    fn of(p: &Project) -> Option<Automation> {
        // Clips by target, each target's from the highest lane down.
        #[allow(clippy::type_complexity)]
        let mut by_target: Vec<(Target, FieldInfo, Vec<(usize, &AutoClip)>)> = Vec::new();
        for (row, lane) in p.lanes_in_order().into_iter().enumerate() {
            for c in lane.clips.iter().filter(|c| lane.on && c.length > 0) {
                match by_target.iter_mut().find(|(t, ..)| *t == c.target) {
                    Some((.., v)) => v.push((row, c)),
                    None => {
                        if let Some(info) = p.control_info(c.target).filter(|i| i.automatable) {
                            by_target.push((c.target, info, vec![(row, c)]));
                        }
                    }
                }
            }
        }
        if by_target.is_empty() {
            return None;
        }
        by_target.sort_by_key(|(t, ..)| *t);
        let slope = jump_frames(p.sample_rate);
        let curves: Vec<AutoCurve> = by_target
            .into_iter()
            .map(|(target, info, mut clips)| {
                // The one that decides first: the latest start, the higher
                // lane, the lower id.
                clips.sort_by_key(|(row, c)| (std::cmp::Reverse(c.start), *row, c.id));
                let mut curve = AutoCurve {
                    target,
                    info,
                    clips: clips.into_iter().map(|(_, c)| c.clone()).collect(),
                    pieces: Vec::new(),
                    slope,
                };
                let mut edges: Vec<u64> = curve
                    .clips
                    .iter()
                    .flat_map(|c| [c.start, c.end()])
                    .collect();
                edges.sort_unstable();
                edges.dedup();
                for t in edges {
                    let covers = curve.clips.iter().position(|c| c.start <= t && t < c.end());
                    let piece = match covers {
                        Some(i) => Piece::Clip(i),
                        None => {
                            // Every clip so far has ended, one of them here;
                            // the first in order wins a tie.
                            let last = curve
                                .clips
                                .iter()
                                .filter(|c| c.end() <= t)
                                .reduce(|a, b| if b.end() > a.end() { b } else { a });
                            match last {
                                Some(c) => Piece::Held(curve.of_clip(c, c.end())),
                                None => continue,
                            }
                        }
                    };
                    curve.pieces.push((t, piece));
                }
                curve
            })
            .collect();
        let mut devices: Vec<AutoDevice> = p
            .devices()
            .filter_map(|(_, d)| {
                let keys = d.kind().fields();
                let fields: Vec<(usize, usize)> = curves
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| match c.target {
                        Target::DeviceParam { device, param } if device == d.id => {
                            Some((keys.iter().position(|f| f.key == param.0)?, i))
                        }
                        _ => None,
                    })
                    .collect();
                (!fields.is_empty()).then(|| AutoDevice {
                    id: d.id,
                    tail: longest_tail(d, &fields, &curves, p.bpm),
                    fields,
                    spare: Mutex::new(d.params().clone()),
                })
            })
            .collect();
        devices.sort_by_key(|d| d.id);
        let mut auto = Automation {
            curves,
            devices,
            tail: 0,
        };
        auto.tail = auto.tail_of(p);
        Some(auto)
    }

    pub fn curve(&self, target: Target) -> Option<&AutoCurve> {
        self.curves
            .binary_search_by_key(&target, |c| c.target)
            .ok()
            .map(|i| &self.curves[i])
    }

    pub fn curves(&self) -> &[AutoCurve] {
        &self.curves
    }

    pub fn device(&self, id: u64) -> Option<&AutoDevice> {
        self.devices
            .binary_search_by_key(&id, |d| d.id)
            .ok()
            .map(|i| &self.devices[i])
    }

    pub fn devices(&self) -> &[AutoDevice] {
        &self.devices
    }

    pub fn tail(&self) -> u64 {
        self.tail
    }

    fn tail_of(&self, p: &Project) -> u64 {
        let device = |d: &Device| {
            let power = self.curve(Target::DeviceOn { device: d.id });
            let own = if d.on { 1.0 } else { 0.0 };
            let on = power.map_or(d.on, |c| c.reach(own).1 > 0.5);
            match self.device(d.id) {
                _ if !on => 0.0,
                Some(a) => a.tail,
                None if d.params().active() => d.params().tail(p.bpm),
                None => 0.0,
            }
        };
        let chain = |c: &[Device]| c.iter().map(device).sum::<f64>();
        let channels = p
            .tracks
            .iter()
            .filter(|t| !t.muted)
            .map(|t: &Track| chain(&t.chain))
            .fold(0.0, f64::max);
        let seconds = (channels + chain(&p.master_chain)).min(MAX_TAIL_SECONDS);
        (seconds * p.sample_rate as f64).ceil() as u64
    }
}

/// The longest tail `d` can have with its automated `fields` anywhere their
/// curves go. A tail only grows or only shrinks along any one setting, so
/// the ends of each one's reach are enough.
fn longest_tail(d: &Device, fields: &[(usize, usize)], curves: &[AutoCurve], bpm: f64) -> f64 {
    let mut p = d.params().clone();
    for &(field, i) in fields {
        let c = &curves[i];
        let (lo, hi) = c.reach(c.info.travel(d.params().field(field)));
        p.set_field(field, c.info.value(lo));
        let low = p.tail(bpm);
        p.set_field(field, c.info.value(hi));
        if low > p.tail(bpm) {
            p.set_field(field, c.info.value(lo));
        }
    }
    p.tail(bpm)
}

// ---- Edits ----

fn err<T>(msg: impl Into<String>) -> Result<T, CommandError> {
    Err(CommandError(msg.into()))
}

fn lane_index(p: &Project, id: u64) -> Result<usize, CommandError> {
    p.automation_lanes
        .iter()
        .position(|l| l.id == id)
        .ok_or_else(|| CommandError(format!("no automation lane {id}")))
}

/// Lane index and position of automation clip `id`.
fn clip_index(p: &Project, id: u64) -> Result<(usize, usize), CommandError> {
    p.automation_lanes
        .iter()
        .enumerate()
        .find_map(|(l, lane)| lane.clips.iter().position(|c| c.id == id).map(|i| (l, i)))
        .ok_or_else(|| CommandError(format!("no automation clip {id}")))
}

fn check_under(p: &Project, under: Option<u64>) -> Result<(), CommandError> {
    match under {
        Some(id) if p.track(id).is_none() => err(format!("no track {id}")),
        Some(id) if p.anchor(under).is_none() => err(format!(
            "track {id} isn't in the timeline: leave under out for the bottom"
        )),
        _ => Ok(()),
    }
}

fn check_span(start: u64, length: u64) -> Result<(), CommandError> {
    if length < MIN_CLIP {
        return err(format!(
            "an automation clip is at least {MIN_CLIP} frames long"
        ));
    }
    if start.checked_add(length).is_none() {
        return err("the clip would end past the end of time");
    }
    Ok(())
}

pub(crate) fn add_lane(
    p: &mut Project,
    under: Option<u64>,
    name: Option<&str>,
) -> Result<(), CommandError> {
    check_under(p, under)?;
    let id = p.new_id();
    p.automation_lanes.push(AutoLane {
        id,
        name: name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map_or_else(default_name, str::to_string),
        on: true,
        under,
        clips: Vec::new(),
    });
    Ok(())
}

pub(crate) fn move_lane(
    p: &mut Project,
    lane: u64,
    under: Option<u64>,
) -> Result<(), CommandError> {
    let i = lane_index(p, lane)?;
    check_under(p, under)?;
    let mut l = p.automation_lanes.remove(i);
    l.under = under;
    p.automation_lanes.push(l);
    Ok(())
}

pub(crate) fn set_lane(
    p: &mut Project,
    lane: u64,
    name: Option<&str>,
    on: Option<bool>,
) -> Result<(), CommandError> {
    let i = lane_index(p, lane)?;
    let l = &mut p.automation_lanes[i];
    if let Some(n) = name {
        l.name = n.trim().to_string();
    }
    if let Some(on) = on {
        l.on = on;
    }
    Ok(())
}

pub(crate) fn delete_lane(p: &mut Project, lane: u64) -> Result<(), CommandError> {
    let i = lane_index(p, lane)?;
    p.automation_lanes.remove(i);
    Ok(())
}

/// Puts `clip` on lane `at` if it is free there, else on the nearest free
/// lane below it under the same track, else on a new one.
fn put(p: &mut Project, at: usize, clip: AutoClip) {
    let anchor = p.anchor(p.automation_lanes[at].under);
    let free = |l: &AutoLane| !l.clips.iter().any(|c| c.overlaps(clip.start, clip.length));
    let below = (at..p.automation_lanes.len())
        .filter(|&i| p.anchor(p.automation_lanes[i].under) == anchor)
        .find(|&i| free(&p.automation_lanes[i]));
    match below {
        Some(i) => p.automation_lanes[i].clips.push(clip),
        None => put_on_new(p, anchor, clip),
    }
}

fn put_on_new(p: &mut Project, under: Option<u64>, clip: AutoClip) {
    let id = p.new_id();
    p.automation_lanes.push(AutoLane {
        id,
        name: default_name(),
        on: true,
        under,
        clips: vec![clip],
    });
}

pub(crate) fn add(
    p: &mut Project,
    target: Target,
    start: u64,
    length: u64,
    lane: Option<u64>,
    points: Option<&[AutoPoint]>,
) -> Result<(), CommandError> {
    p.control(target)?;
    check_span(start, length)?;
    let points = match points {
        Some(points) => clean_points(points)?,
        None => {
            // Flat at what the control is now, so nothing changes yet.
            let v = p.own_travel(target).unwrap_or(0.0);
            [AutoPoint::new(0, v), AutoPoint::new(length, v)].into()
        }
    };
    let lane = lane.map(|l| lane_index(p, l)).transpose()?;
    let clip = AutoClip {
        id: p.new_id(),
        start,
        length,
        offset: 0,
        target,
        points,
    };
    if let Some(at) = lane {
        put(p, at, clip);
        return Ok(());
    }
    // Under the target's track, on a lane that plays.
    let anchor = p.anchor(p.target_channel(target));
    let free = p.automation_lanes.iter().position(|l| {
        l.on && p.anchor(l.under) == anchor && !l.clips.iter().any(|c| c.overlaps(start, length))
    });
    match free {
        Some(i) => p.automation_lanes[i].clips.push(clip),
        None => put_on_new(p, anchor, clip),
    }
    Ok(())
}

pub(crate) fn set_points(
    p: &mut Project,
    clip: u64,
    points: &[AutoPoint],
) -> Result<(), CommandError> {
    let (l, i) = clip_index(p, clip)?;
    p.automation_lanes[l].clips[i].points = clean_points(points)?;
    Ok(())
}

pub(crate) fn set_target(p: &mut Project, clip: u64, target: Target) -> Result<(), CommandError> {
    let (l, i) = clip_index(p, clip)?;
    p.control(target)?;
    p.automation_lanes[l].clips[i].target = target;
    Ok(())
}

pub(crate) fn move_clip(
    p: &mut Project,
    clip: u64,
    start: u64,
    lane: Option<u64>,
) -> Result<(), CommandError> {
    let (l, i) = clip_index(p, clip)?;
    let to = lane.map_or(Ok(l), |id| lane_index(p, id))?;
    check_span(start, p.automation_lanes[l].clips[i].length)?;
    let mut c = p.automation_lanes[l].clips.remove(i);
    c.start = start;
    put(p, to, c);
    Ok(())
}

/// Crops or extends a clip in place, no further than its neighbours on the
/// lane.
pub(crate) fn trim(
    p: &mut Project,
    clip: u64,
    start: u64,
    length: u64,
) -> Result<(), CommandError> {
    check_span(start, length)?;
    let (l, i) = clip_index(p, clip)?;
    let clips = &mut p.automation_lanes[l].clips;
    let was = clips[i].clone();
    let others = || clips.iter().filter(|c| c.id != clip);
    let lo = others()
        .map(AutoClip::end)
        .filter(|&e| e <= was.start)
        .max()
        .unwrap_or(0);
    let hi = others()
        .map(|c| c.start)
        .filter(|&s| s >= was.end())
        .min()
        .unwrap_or(u64::MAX);
    let (start, end) = (start.max(lo), (start + length).min(hi));
    if end < start + MIN_CLIP {
        return err("another automation clip is in the way");
    }
    let c = &mut clips[i];
    // Where the curve starts on the timeline stays put.
    if start + was.offset >= was.start {
        c.offset = start + was.offset - was.start;
    } else {
        // Out past the curve's start: it moves later, and is flat before.
        let more = was.start - was.offset - start;
        let mut points = was.points.to_vec();
        for pt in &mut points {
            pt.at = pt.at.saturating_add(more);
        }
        c.points = points.into();
        c.offset = 0;
    }
    c.start = start;
    c.length = end - start;
    Ok(())
}

/// Cuts a clip in two. Both halves keep the whole curve and show their part
/// of it, so they play as before and either can be trimmed back out. Where
/// the segment that is cut can be split exactly (a [`AutoShape::Curve`], or
/// a hold before its jump) the cut gets a point of its own.
pub(crate) fn split(p: &mut Project, clip: u64, at: u64) -> Result<(), CommandError> {
    let (l, i) = clip_index(p, clip)?;
    let slope = jump_frames(p.sample_rate);
    let c = &p.automation_lanes[l].clips[i];
    if at < c.start + MIN_CLIP || at + MIN_CLIP > c.end() {
        return err("split inside the clip, away from its edges");
    }
    let mut left = c.clone();
    let mut right = c.clone();
    left.length = at - c.start;
    right.start = at;
    right.offset = c.offset + left.length;
    right.length -= left.length;
    let points = with_point(&c.points, right.offset, slope);
    left.points = points.clone();
    right.points = points;
    right.id = p.new_id();
    let clips = &mut p.automation_lanes[l].clips;
    clips[i] = left;
    clips.insert(i + 1, right);
    Ok(())
}

/// The same curve with a point at `x`, if there can be one that changes
/// nothing.
fn with_point(points: &Arc<[AutoPoint]>, x: u64, slope: f64) -> Arc<[AutoPoint]> {
    let k = points.partition_point(|p| p.at < x);
    if points.get(k).is_some_and(|p| p.at == x) {
        return points.clone();
    }
    let mut v = points.to_vec();
    let value = curve_at(points, x as f64, slope);
    let mut new = AutoPoint::new(x, value);
    if k > 0 && k < v.len() {
        let (a, b) = (v[k - 1], v[k]);
        let len = (b.at - a.at) as f64;
        match a.shape {
            // Part of an exponential is one too, as bent as it is long.
            AutoShape::Curve => {
                v[k - 1].tension = a.tension * (x - a.at) as f64 / len;
                new.tension = a.tension * (b.at - x) as f64 / len;
            }
            AutoShape::Hold if (b.at - x) as f64 >= slope => new.shape = AutoShape::Hold,
            _ => return points.clone(),
        }
    }
    v.insert(k, new);
    v.into()
}

/// A copy of a clip just after it, its curve its own.
pub(crate) fn duplicate(p: &mut Project, clip: u64) -> Result<(), CommandError> {
    let (l, i) = clip_index(p, clip)?;
    let mut c = p.automation_lanes[l].clips[i].clone();
    c.start = c.end();
    check_span(c.start, c.length)?;
    c.id = p.new_id();
    put(p, l, c);
    Ok(())
}

pub(crate) fn delete(p: &mut Project, clip: u64) -> Result<(), CommandError> {
    let (l, i) = clip_index(p, clip)?;
    p.automation_lanes[l].clips.remove(i);
    // A lane goes with its last clip, so none is left behind empty.
    if p.automation_lanes[l].clips.is_empty() {
        p.automation_lanes.remove(l);
    }
    Ok(())
}

/// Drops the clips whose control has gone, and the lanes that empties.
pub(crate) fn prune(p: &mut Project) {
    let mut lanes = std::mem::take(&mut p.automation_lanes);
    lanes.retain_mut(|l| {
        let had = !l.clips.is_empty();
        l.clips.retain(|c| p.control_info(c.target).is_some());
        !(had && l.clips.is_empty())
    });
    p.automation_lanes = lanes;
}

/// Track `id` has gone: its lanes that still hold clips go to the bottom,
/// the empty ones with it.
pub(crate) fn unhook(p: &mut Project, id: u64) {
    prune(p);
    let (mut under, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut p.automation_lanes)
        .into_iter()
        .partition(|l| l.under == Some(id));
    under.retain(|l| !l.clips.is_empty());
    for l in &mut under {
        l.under = None;
    }
    rest.extend(under);
    p.automation_lanes = rest;
}

/// The project's rate goes from `from` to `to`: curves keep their time.
pub(crate) fn change_rate(p: &mut Project, from: u32, to: u32) {
    let k = to as f64 / from.max(1) as f64;
    let scale = |v: u64| (v as f64 * k).round() as u64;
    for c in p.automation_lanes.iter_mut().flat_map(|l| &mut l.clips) {
        let end = scale(c.end());
        c.start = scale(c.start);
        c.length = (end - c.start).max(1);
        c.offset = scale(c.offset);
        c.points = c
            .points
            .iter()
            .map(|pt| AutoPoint {
                at: scale(pt.at),
                ..*pt
            })
            .collect();
    }
}

/// Lanes read from a project file, for `p` once its tracks are in: clips
/// with no control or points to go by are dropped, the rest put in range.
pub(crate) fn restore(p: &mut Project, lanes: Vec<AutoLane>) {
    p.automation_lanes = lanes;
    let known: Vec<u64> = p.tracks.iter().map(|t| t.id).collect();
    for l in &mut p.automation_lanes {
        l.under = l.under.filter(|id| known.contains(id));
        l.clips.retain_mut(|c| {
            let Ok(points) = clean_points(&c.points) else {
                return false;
            };
            c.points = points;
            check_span(c.start, c.length).is_ok() && c.offset.checked_add(c.length).is_some()
        });
    }
    prune(p);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use crate::device::{DelayParams, ReverbParams};
    use crate::model::{Clip, Send, Source};

    const RATE: u32 = 48_000;
    const MIX: Target = Target::DeviceParam {
        device: 10,
        param: ParamKey("mix"),
    };

    /// Track 1 "Pad" with a reverb (10), sending to the master and to 2;
    /// track 2 "Bus", mixer only; track 3 "Kick".
    fn project() -> Project {
        let src = Arc::new(Source::new(1, vec![0.5; 48_000]).with_id(20));
        let track = |id, name: &str| Track {
            id,
            name: name.into(),
            ..Track::default()
        };
        let mut p = Project::with_tracks(
            RATE,
            vec![
                Track {
                    clips: vec![Clip {
                        id: 21,
                        ..Clip::new(src.clone(), 0)
                    }],
                    chain: vec![Device::new(
                        10,
                        DeviceParams::Reverb(ReverbParams::default()),
                        RATE,
                    )],
                    sends: vec![Send::master(), Send { to: 2, gain: 0.5 }],
                    ..track(1, "Pad")
                },
                Track {
                    lane: false,
                    ..track(2, "Bus")
                },
                track(3, "Kick"),
            ],
        );
        p.sources.push(src);
        p.next_id = 100;
        p
    }

    fn add(target: Target, start: u64, length: u64) -> Command {
        Command::AddAutomation {
            target,
            start,
            length,
            lane: None,
            points: None,
        }
    }

    fn drive(target: Target, start: u64, length: u64, from: f64, to: f64) -> Command {
        Command::AddAutomation {
            target,
            start,
            length,
            lane: None,
            points: Some(vec![AutoPoint::new(0, from), AutoPoint::new(length, to)]),
        }
    }

    fn run(p: &Project, commands: &[Command]) -> Project {
        commands.iter().fold(p.clone(), |p, c| {
            c.apply(&p).unwrap_or_else(|e| panic!("{c:?}: {e}"))
        })
    }

    fn clip(p: &Project, id: u64) -> &AutoClip {
        p.automation_clips().find(|(_, c)| c.id == id).unwrap().1
    }

    /// (lane id, under, clip ids) of every lane.
    fn lanes(p: &Project) -> Vec<(u64, Option<u64>, Vec<u64>)> {
        p.automation_lanes
            .iter()
            .map(|l| (l.id, l.under, l.clips.iter().map(|c| c.id).collect()))
            .collect()
    }

    #[test]
    fn the_curve_matches_the_shared_vectors() {
        #[derive(Deserialize)]
        struct File {
            slope: f64,
            curves: Vec<Curve>,
        }
        #[derive(Deserialize)]
        struct Curve {
            name: String,
            points: Vec<AutoPoint>,
            samples: Vec<(f64, f64)>,
        }
        let file: File =
            serde_json::from_str(include_str!("../tests/automation_vectors.json")).unwrap();
        assert!(file.curves.len() >= 10);
        for c in &file.curves {
            for &(x, want) in &c.samples {
                let got = curve_at(&c.points, x, file.slope);
                assert!(
                    (got - want).abs() < 1e-9,
                    "{} at {x}: {got}, not {want}",
                    c.name
                );
            }
        }
    }

    /// Every control and what its travel maps to, for the UI's copy of
    /// [`FieldInfo::value`]. `DAWG_BLESS=1` writes it anew after the table
    /// changed.
    #[test]
    fn the_control_table_matches_the_shared_one() {
        let kinds = DeviceKind::ALL.iter().flat_map(|k| k.fields());
        let samples: Vec<Vec<(f64, f32)>> = kinds
            .chain([VOLUME, PAN, SEND, POWER])
            .map(|f| {
                [0.0, 0.1, 0.25, 0.5, 0.55, 0.75, 0.9, 1.0]
                    .map(|t| (t, f.value(t)))
                    .to_vec()
            })
            .collect();
        let now = serde_json::json!({
            "about": "Every control (automation::control_table) and its value at points of its travel, in the table's order: the devices' controls, then volume, pan, send and power. For the UI's tests.",
            "table": control_table(),
            "samples": samples,
        });
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/control_table.json");
        if std::env::var_os("DAWG_BLESS").is_some() {
            let text = serde_json::to_string(&now).unwrap();
            std::fs::write(path, text + "\n").unwrap();
        }
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved["table"], now["table"]);
        for (a, b) in saved["samples"].as_array().unwrap().iter().zip(&samples) {
            for (a, &(t, v)) in a.as_array().unwrap().iter().zip(b) {
                let was = a[1].as_f64().unwrap() as f32;
                assert!(
                    (was - v).abs() <= v.abs() * 1e-5 + 1e-6,
                    "{t}: {v}, not {was}"
                );
            }
        }
    }

    #[test]
    fn bends_are_mirrored_and_sharp_at_the_end() {
        for i in 0..=20 {
            let t = i as f64 / 20.0;
            assert_eq!(bend(t, 0.0), t);
            for c in [0.1, 0.5, 1.0] {
                assert!((bend(t, -c) - (1.0 - bend(1.0 - t, c))).abs() < 1e-12);
            }
        }
        assert!(bend(0.5, 1.0) < 0.01 && bend(0.5, -1.0) > 0.99);
    }

    #[test]
    fn every_control_maps_there_and_back() {
        let mut all: Vec<FieldInfo> = DeviceKind::ALL.iter().flat_map(|k| k.fields()).collect();
        all.extend([VOLUME, PAN, SEND, POWER]);
        for f in all {
            assert_eq!((f.value(0.0), f.value(1.0)), (f.min, f.max), "{}", f.key);
            for i in 0..=16 {
                let v = f.min + (f.max - f.min) * i as f32 / 16.0;
                let v = if f.unit.switched() { v.round() } else { v };
                let back = f.value(f.travel(v));
                assert!(
                    (back - v).abs() <= v.abs() * 1e-5 + 1e-6,
                    "{} {v} {back}",
                    f.key
                );
            }
        }
        // The law of the volume knob: 0 dB at three quarters.
        assert_eq!(VOLUME.travel_of_gain(1.0), 0.75);
        assert_eq!((VOLUME.gain(0.75), VOLUME.gain(0.0)), (1.0, 0.0));
        assert!((VOLUME.travel(-12.0) - 0.75 * 10f64.powf(-12.0 / 40.0)).abs() < 1e-9);
        assert!((SEND.value(0.875) - 3.0).abs() < 1e-5);
        // A linear gain survives, to the bit up to 0 dB.
        for db in [-60.0, -6.0, -0.1, 0.0, 3.0, 12.0] {
            let g = crate::command::db_to_gain(db);
            let back = VOLUME.gain(VOLUME.travel_of_gain(g as f64)) as f32;
            assert!((back - g).abs() <= if db <= 0.0 { 0.0 } else { g * 2e-7 });
        }
    }

    #[test]
    fn what_cannot_be_automated_is_marked() {
        let fixed: Vec<&str> = DeviceKind::ALL
            .iter()
            .flat_map(|k| k.fields())
            .filter(|f| !f.automatable)
            .map(|f| f.key)
            .collect();
        assert_eq!(fixed, ["lookaheadMs", "sync", "beats", "timeMs"]);
        let mut p = project();
        p.tracks[0].chain.push(Device::new(
            11,
            DeviceParams::Delay(DelayParams::default()),
            RATE,
        ));
        let on = |device, key| Target::DeviceParam {
            device,
            param: ParamKey::new(key).unwrap(),
        };
        for bad in [
            on(11, "timeMs"),
            on(11, "decayS"),
            on(12, "mix"),
            Target::DeviceOn { device: 12 },
            Target::Volume { channel: 9 },
            Target::Pan { channel: MASTER },
            Target::Send { from: 1, to: 3 },
        ] {
            assert!(add(bad, 0, 1000).apply(&p).is_err(), "{bad:?}");
        }
        assert!(serde_json::from_str::<Target>(
            r#"{"type":"device_param","device":1,"param":"x"}"#
        )
        .is_err());
        assert!(add(MIX, 0, 4).apply(&p).is_err());
        assert!(add(MIX, u64::MAX - 10, 100).apply(&p).is_err());
    }

    #[test]
    fn a_lane_goes_with_its_last_clip() {
        let p = run(
            &project(),
            &[
                add(MIX, 0, 1000),
                add(Target::Pan { channel: 1 }, 2000, 1000),
                add(Target::Volume { channel: 1 }, 0, 1000),
            ],
        );
        assert_eq!(p.automation_lanes.len(), 2);
        let first: Vec<u64> = p.automation_lanes[0].clips.iter().map(|c| c.id).collect();
        let second = p.automation_lanes[1].clips[0].id;
        // One of two clips: the lane stays.
        let q = run(&p, &[Command::DeleteAutomation { clip: first[0] }]);
        assert_eq!(q.automation_lanes.len(), 2);
        // Its only clip: the lane goes too.
        let q = run(&p, &[Command::DeleteAutomation { clip: second }]);
        assert_eq!(q.automation_lanes.len(), 1);
        assert_eq!(q.automation_lanes[0].clips.len(), 2);
    }

    #[test]
    fn a_new_clip_is_flat_where_the_control_is() {
        let p = run(&project(), &[add(MIX, 1000, 4000)]);
        let c = clip(&p, 100);
        assert_eq!(
            (c.start, c.length, c.offset, c.points.len()),
            (1000, 4000, 0, 2)
        );
        let of = |t| p.automated_travel(MIX, t);
        assert_eq!(
            (of(999), of(1000), of(9999)),
            (None, Some(0.25), Some(0.25))
        );
    }

    #[test]
    fn the_clip_decides_then_its_end_then_the_control() {
        let p = run(
            &project(),
            &[
                drive(MIX, 1000, 1000, 0.0, 1.0),
                drive(MIX, 4000, 1000, 1.0, 0.5),
            ],
        );
        let at = |t| p.automated_travel(MIX, t);
        assert_eq!(at(0), None);
        assert_eq!(at(1000), Some(0.0));
        assert_eq!(at(1500), Some(0.5));
        // Holds the end value until the next.
        assert_eq!((at(2000), at(3999)), (Some(1.0), Some(1.0)));
        assert_eq!(at(4500), Some(0.75));
        assert_eq!(at(1 << 40), Some(0.5));
        // A lane that is off doesn't count.
        let lane = p.automation_lanes[0].id;
        let off = run(
            &p,
            &[Command::SetAutomationLane {
                lane,
                name: None,
                on: Some(false),
            }],
        );
        assert_eq!(off.automated_travel(MIX, 1500), None);
        assert!(off.automation().is_none());
    }

    #[test]
    fn overlaps_go_to_the_latest_start_then_the_higher_lane() {
        let flat = |start, length, v| drive(MIX, start, length, v, v);
        // Each lands on a lane of its own.
        let p = run(
            &project(),
            &[
                flat(0, 9000, 0.1),
                flat(1000, 2000, 0.2),
                flat(1000, 3000, 0.3),
            ],
        );
        assert_eq!(p.automation_lanes.len(), 3);
        let at = |p: &Project, t| p.automated_travel(MIX, t).unwrap();
        assert_eq!(at(&p, 500), 0.1);
        assert_eq!(at(&p, 1500), 0.2);
        assert_eq!(at(&p, 3500), 0.3);
        // Back to the first one, which still covers; then it ended last.
        assert_eq!((at(&p, 4500), at(&p, 9500)), (0.1, 0.1));
        // The lane below moves to under the track, above the rest.
        let last = p.automation_lanes[2].id;
        let first = p.automation_lanes[1].id;
        let p = run(
            &p,
            &[Command::MoveAutomationLane {
                lane: first,
                under: None,
            }],
        );
        assert_eq!(p.lanes_in_order()[1].id, last);
        assert_eq!(at(&p, 1500), 0.3);
        // Ended together: the one that would have decided holds.
        let p = run(&project(), &[flat(0, 2000, 0.1), flat(500, 1500, 0.2)]);
        assert_eq!(at(&p, 2000), 0.2);
    }

    #[test]
    fn clips_find_a_free_lane_where_they_belong() {
        let p = run(
            &project(),
            &[
                add(MIX, 0, 1000),
                add(Target::Volume { channel: 1 }, 2000, 1000),
                add(Target::Pan { channel: 1 }, 500, 1000),
                add(Target::Volume { channel: MASTER }, 0, 1000),
                add(Target::Volume { channel: 2 }, 0, 1000),
            ],
        );
        assert_eq!(
            lanes(&p),
            [
                (101, Some(1), vec![100, 102]),
                (104, Some(1), vec![103]),
                (106, None, vec![105]),
                (108, None, vec![107]),
            ]
        );
        // Moved onto another clip: to the next free lane below, or a new
        // one.
        let mv = |clip, start, lane| Command::MoveAutomation { clip, start, lane };
        let q = run(&p, &[mv(103, 0, Some(101))]);
        assert_eq!(lanes(&q)[1], (104, Some(1), vec![103]));
        let q = run(&p, &[mv(100, 500, Some(104))]);
        assert_eq!(lanes(&q)[4], (109, Some(1), vec![100]));
        assert!(mv(100, 0, Some(99)).apply(&p).is_err());
        assert!(mv(99, 0, None).apply(&p).is_err());
    }

    #[test]
    fn trims_keep_the_curve_in_place() {
        let p = run(&project(), &[drive(MIX, 10_000, 10_000, 0.0, 1.0)]);
        let trim = |start, length| Command::TrimAutomation {
            clip: 100,
            start,
            length,
        };
        let q = run(&p, &[trim(12_000, 4000)]);
        assert_eq!(clip(&q, 100).offset, 2000);
        assert_eq!(q.automated_travel(MIX, 13_000), Some(0.3));
        assert_eq!(q.automated_travel(MIX, 19_000), Some(0.6));
        // Back out, and past the ends, where it's flat.
        let q = run(&q, &[trim(5000, 20_000)]);
        for (t, v) in [(5000, 0.0), (10_000, 0.0), (15_000, 0.5), (24_000, 1.0)] {
            assert_eq!(q.automated_travel(MIX, t), Some(v), "{t}");
        }
        // No further than the neighbours on the lane.
        let r = run(&p, &[add(MIX, 25_000, 1000), trim(10_000, 50_000)]);
        assert_eq!(clip(&r, 100).end(), 25_000);
    }

    #[test]
    fn both_halves_of_a_split_play_as_before() {
        let shapes = [
            (AutoShape::Curve, 0.0),
            (AutoShape::Curve, 0.7),
            (AutoShape::Curve, -1.0),
            (AutoShape::S, 0.2),
            (AutoShape::Hold, 0.0),
            (AutoShape::Stairs, 0.0),
        ];
        for (shape, tension) in shapes {
            let a = AutoPoint {
                shape,
                tension,
                steps: 5,
                ..AutoPoint::new(0, 0.1)
            };
            let p = run(
                &project(),
                &[Command::AddAutomation {
                    target: MIX,
                    start: 100,
                    length: 9600,
                    lane: None,
                    points: Some(vec![a, AutoPoint::new(9600, 0.9)]),
                }],
            );
            for at in [1000, 5000, 9500] {
                let q = run(&p, &[Command::SplitAutomation { clip: 100, at }]);
                assert_eq!(q.automation_clips().count(), 2);
                assert_eq!((clip(&q, 100).end(), clip(&q, 102).start), (at, at));
                for t in (100..9800).step_by(7) {
                    let (x, y) = (p.automated_travel(MIX, t), q.automated_travel(MIX, t));
                    let d = (x.unwrap() - y.unwrap()).abs();
                    assert!(d < 1e-9, "{shape:?} cut at {at}, frame {t}");
                }
                let points = clip(&q, 102).points.len();
                let exact = shape == AutoShape::Curve || (shape == AutoShape::Hold && at < 8000);
                assert_eq!(points, if exact { 3 } else { 2 });
            }
        }
    }

    #[test]
    fn copies_have_curves_of_their_own() {
        let p = run(
            &project(),
            &[
                add(MIX, 0, 1000),
                Command::DuplicateAutomation { clip: 100 },
                Command::SetAutomation {
                    clip: 102,
                    points: vec![AutoPoint::new(700, 9.0), AutoPoint::new(0, -1.0)],
                },
            ],
        );
        assert_eq!(clip(&p, 102).start, 1000);
        assert_eq!(clip(&p, 100).points[0].value, 0.25);
        // Sorted, and clamped.
        let c = &clip(&p, 102).points;
        assert_eq!((c[0].at, c[0].value, c[1].value), (0, 0.0, 1.0));
        let set = |points| Command::SetAutomation { clip: 100, points }.apply(&p);
        assert!(set(vec![]).is_err());
        assert!(set(vec![AutoPoint::new(0, f64::NAN)]).is_err());
        let q = run(
            &p,
            &[
                Command::SetAutomationTarget {
                    clip: 100,
                    target: Target::Pan { channel: 3 },
                },
                Command::DeleteAutomation { clip: 102 },
            ],
        );
        assert_eq!(q.automation_clips().count(), 1);
        assert_eq!(
            q.target_label(clip(&q, 100).target).unwrap(),
            "C3 Kick · Pan"
        );
    }

    #[test]
    fn what_loses_its_control_goes_with_it() {
        let send = Target::Send { from: 1, to: 2 };
        let kick = Target::Volume { channel: 3 };
        let p = run(
            &project(),
            &[
                add(MIX, 0, 1000),
                add(Target::DeviceOn { device: 10 }, 1000, 1000),
                add(send, 2000, 1000),
                Command::AddAutomationLane {
                    under: Some(1),
                    name: Some(" Extra ".into()),
                },
                Command::AddAutomation {
                    target: kick,
                    start: 5000,
                    length: 1000,
                    lane: Some(101),
                    points: None,
                },
            ],
        );
        let targets =
            |p: &Project| -> Vec<Target> { p.automation_clips().map(|(_, c)| c.target).collect() };
        assert_eq!(p.automation_lanes[1].name, "Extra");
        let q = run(&p, &[Command::RemoveDevice { device: 10 }]);
        assert_eq!(targets(&q), [send, kick]);
        let q = run(&p, &[Command::RemoveSend { from: 1, to: 2 }]);
        assert_eq!(targets(&q).len(), 3);
        let q = run(&p, &[Command::DeleteTrack { track: 2 }]);
        assert!(!targets(&q).contains(&send));
        // Its track gone, the lane that still drives the kick goes to the
        // bottom; the empty one goes too.
        let q = run(&p, &[Command::DeleteTrack { track: 1 }]);
        assert_eq!(targets(&q), [kick]);
        assert_eq!(lanes(&q), [(101, None, vec![105])]);
        // A copy of a channel has no automation.
        let q = run(&p, &[Command::DuplicateTrack { track: 1 }]);
        assert_eq!(targets(&q), targets(&p));
        // A lane goes with its clips.
        let q = run(&p, &[Command::DeleteAutomationLane { lane: 101 }]);
        assert!(targets(&q).is_empty());
        assert!(Command::DeleteAutomationLane { lane: 9 }.apply(&p).is_err());
        assert!(Command::AddAutomationLane {
            under: Some(2),
            name: None
        }
        .apply(&p)
        .is_err());
    }

    #[test]
    fn the_tail_is_the_longest_the_curves_reach() {
        let decay = Target::DeviceParam {
            device: 10,
            param: ParamKey("decayS"),
        };
        let seconds = |p: &Project| p.tail_frames() as f64 / RATE as f64;
        let mut p = project();
        assert!((seconds(&p) - 2.01).abs() < 1e-3);
        // From 0.1 s up to 20 s, trimmed at 1/2: about 1.41 s; its own 2 s
        // is never heard, as the clip is there from the start.
        let c = Command::AddAutomation {
            target: decay,
            start: 0,
            length: 5000,
            lane: None,
            points: Some(vec![AutoPoint::new(0, 0.0), AutoPoint::new(10_000, 1.0)]),
        };
        let q = run(&p, &[c]);
        assert!((seconds(&q) - (0.1 * 200f64.sqrt() + 0.01)).abs() < 1e-3);
        // Mix at 0 has no tail, unless a curve opens it.
        assert!(p.tracks[0].chain[0].set_params(
            DeviceParams::Reverb(ReverbParams {
                mix: 0.0,
                ..ReverbParams::default()
            }),
            RATE
        ));
        assert_eq!(seconds(&p), 0.0);
        let q = run(&p, &[drive(MIX, 0, 1000, 0.0, 1.0)]);
        assert!((seconds(&q) - 2.01).abs() < 1e-3);
        // Power off, and never on.
        let power = Target::DeviceOn { device: 10 };
        let q = run(&q, &[drive(power, 0, 1000, 0.0, 0.0)]);
        assert_eq!(seconds(&q), 0.0);
    }

    #[test]
    fn automation_counts_in_the_length() {
        let p = run(&project(), &[add(MIX, 40_000, 20_000)]);
        assert_eq!(p.end(), 60_000);
        assert_eq!(p.audible_span(), Some((0, 60_000)));
        assert!(!p.same_edit(&project()));
    }

    #[test]
    fn a_change_of_rate_keeps_the_time() {
        let mut p = run(&project(), &[drive(MIX, 4800, 9600, 0.0, 1.0)]);
        change_rate(&mut p, 48_000, 24_000);
        let c = clip(&p, 100);
        assert_eq!((c.start, c.length, c.points[1].at), (2400, 4800, 4800));
    }

    #[test]
    fn commands_read_as_plain_json() {
        let c: Command = serde_json::from_str(
            r#"{"type":"add_automation","target":{"type":"device_param","device":10,"param":"mix"},
                "start":0,"length":1000,"points":[{"at":0,"value":1,"shape":"hold"}]}"#,
        )
        .unwrap();
        let p = run(&project(), &[c]);
        assert_eq!(clip(&p, 100).points[0].shape, AutoShape::Hold);
        assert_eq!(clip(&p, 100).points[0].steps, 4);
        assert_eq!(add(MIX, 0, 1000).label_in(&p), "Automate Reverb Mix");
        let set = Command::SetAutomation {
            clip: 100,
            points: vec![],
        };
        assert_eq!(set.label_in(&p), "Automation: Reverb Mix");
    }

    #[test]
    fn overrides_go_with_the_automation() {
        let mut p = Project::with_tracks(
            48_000,
            vec![Track {
                id: 1,
                ..Track::default()
            }],
        );
        p.next_id = 100;
        let (volume, pan) = (Target::Volume { channel: 1 }, Target::Pan { channel: 1 });
        let mut held = Overrides::default();
        // Nothing automates it: nothing to override.
        held.set(&p, volume, -6.0).unwrap();
        assert!(held.list().is_empty());
        assert!(held.set(&p, Target::Volume { channel: 9 }, 0.0).is_err());
        for target in [volume, pan] {
            let add = Command::AddAutomation {
                target,
                start: 0,
                length: 1000,
                lane: None,
                points: None,
            };
            p = add.apply(&p).unwrap();
        }
        held.set(&p, volume, -6.0).unwrap();
        held.set(&p, volume, 40.0).unwrap();
        held.set(&p, pan, 0.0).unwrap();
        assert_eq!(held.list().len(), 2);
        assert_eq!(held.list()[0].value, 12.0);
        assert_eq!(held.travels(&p), [(volume, 1.0), (pan, 0.5)]);
        assert!(held.set(&p, pan, f32::NAN).is_err());
        held.release(Some(pan));
        assert_eq!(held.list().len(), 1);
        let clip = p.automation_of(volume).next().unwrap().id;
        p = Command::DeleteAutomation { clip }.apply(&p).unwrap();
        held.prune(&p);
        assert!(held.list().is_empty());
    }
}
