//! Edits as plain data. The UI, the CLI and the MCP server all describe a
//! change as a [`Command`]; [`Command::apply`] checks it and returns the new
//! project, leaving the old snapshot untouched for undo.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::automation::{self, AutoPoint, Target};
use crate::device::{Device, DeviceKind, DeviceParams, MAX_DEVICES};
use crate::eq::{EqBand, MAX_BANDS};
use crate::model::{
    Clip, EnvPoint, FadeCurve, Project, Send, Track, ENV_MAX, MASTER, MAX_BPM, MIN_BPM,
};
use crate::stretch::{MAX_PITCH, MAX_STRETCH, MIN_STRETCH};

/// Shortest clip a trim or split can leave, in frames.
pub const MIN_CLIP: u64 = 16;

/// Tracks and clips are addressed by their stable ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    /// Set which source frames a clip plays and where it sits. Crop and
    /// edge-trims are both this.
    TrimClip {
        clip: u64,
        start: u64,
        offset: u64,
        len: u64,
    },
    /// Move a clip to `start` on `track` (its own or another).
    MoveClip {
        clip: u64,
        track: u64,
        start: u64,
    },
    /// Clip gain in dB, -96 (silence) to +24.
    SetClipGain {
        clip: u64,
        gain_db: f32,
    },
    /// Fade lengths in frames; clamped so they fit inside the clip. Curves
    /// left out stay as they are.
    SetClipFades {
        clip: u64,
        fade_in: u64,
        fade_out: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        curve_in: Option<FadeCurve>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        curve_out: Option<FadeCurve>,
    },
    /// Play a clip backwards (or forwards again). The clip keeps its place
    /// and length; its envelope turns around with the audio.
    ReverseClip {
        clip: u64,
        reversed: bool,
    },
    /// Replace a clip's volume envelope. Points are source frames and linear
    /// gains (0 to 1.25), each with the shape of the segment after it (left
    /// out, a straight line); they are sorted, and values are clamped.
    SetEnvelope {
        clip: u64,
        points: Vec<EnvPoint>,
    },
    /// Time-stretch a clip: `stretch` timeline frames per source frame
    /// (0.25 to 4), keeping its pitch. The clip keeps the same audio, so its
    /// length and fades scale with it. With `start`, the clip also moves
    /// there (stretching from the left edge).
    StretchClip {
        clip: u64,
        stretch: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
    },
    /// Pitch-shift a clip by `semitones` (-24 to 24), keeping its length.
    SetClipPitch {
        clip: u64,
        semitones: f32,
    },
    /// Place a source on a track; the whole source, at `start`.
    AddClip {
        source: u64,
        track: u64,
        start: u64,
    },
    DeleteClip {
        clip: u64,
    },
    /// Cut a clip in two at timeline frame `at`.
    SplitClip {
        clip: u64,
        at: u64,
    },
    /// Copy a clip to just after itself, on the same track.
    DuplicateClip {
        clip: u64,
    },
    /// A new empty channel at the end, sending to the master. With `lane`
    /// false it is a mixer-only channel (a return or bus): no timeline lane.
    AddTrack {
        name: String,
        #[serde(default = "yes", skip_serializing_if = "is_true")]
        lane: bool,
    },
    /// A channel and every clip on it. Sends and sidechains from other
    /// channels into it go too; a channel left with no output falls back
    /// to the master.
    DeleteTrack {
        track: u64,
    },
    /// A copy of a channel right after it: its devices, sends, volume and
    /// pan, without clips.
    DuplicateTrack {
        track: u64,
    },
    /// Show a channel in the timeline, or keep it to the mixer.
    SetTrackLane {
        track: u64,
        lane: bool,
    },
    /// Add a device to a channel's chain (`channel` 0 is the master) at
    /// `index` (the end when left out), with its default settings or
    /// `params`.
    AddDevice {
        channel: u64,
        kind: DeviceKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<DeviceParams>,
    },
    /// Change a device's settings (all of them, of its own kind, clamped
    /// into range) and/or turn it on or off (bypass).
    SetDevice {
        device: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<DeviceParams>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<bool>,
    },
    /// Move a device to position `index` of `channel`'s chain (its own or
    /// another's; 0 is the master).
    MoveDevice {
        device: u64,
        channel: u64,
        index: usize,
    },
    /// Copy a device to position `index` of `channel`'s chain.
    CopyDevice {
        device: u64,
        channel: u64,
        index: usize,
    },
    RemoveDevice {
        device: u64,
    },
    /// Where a compressor listens ("Input from"): a channel id, or `None`
    /// for its own input. Fails if it would make a loop.
    SetSidechain {
        device: u64,
        #[serde(default)]
        from: Option<u64>,
    },
    /// Send channel `from` into channel `to` (0 is the master) at `gain_db`
    /// (-96 to +6), after `from`'s volume and pan; adds the send or sets
    /// its level. Fails if it would make a loop.
    SetSend {
        from: u64,
        to: u64,
        gain_db: f32,
    },
    /// Stop sending `from` into `to`. A channel with no sends is silent.
    RemoveSend {
        from: u64,
        to: u64,
    },
    RenameTrack {
        track: u64,
        name: String,
    },
    /// Track volume (-96 to +12 dB), pan (-1 to 1), mute and solo. Fields
    /// left out stay as they are.
    SetTrackMix {
        track: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gain_db: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pan: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        solo: Option<bool>,
    },
    /// Replace the bands of a track's first EQ device, adding one at the
    /// start of its chain if it has none (at most 12 bands; values are
    /// clamped into range). `bypass` turns that EQ off and on, keeping the
    /// bands; left out, it stays as it is.
    SetTrackEq {
        track: u64,
        bands: Vec<EqBand>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bypass: Option<bool>,
    },
    /// Move a track to position `index` (0 is the top; past the end is the
    /// bottom).
    MoveTrack {
        track: u64,
        index: usize,
    },
    /// A track's colour, as an index into the clip palette; `None` goes back
    /// to colouring by position.
    SetTrackColor {
        track: u64,
        #[serde(default)]
        color: Option<u8>,
    },
    /// What a track holds: a category id (drums, perc, bass, leads, pads,
    /// vox, fx, foley, ambience, music, ui), or `None` for none. It sets the
    /// track's colour unless one was picked, and renames a track still
    /// called "Track N" after it.
    SetTrackCategory {
        track: u64,
        #[serde(default)]
        category: Option<String>,
    },
    /// Tempo of the bars-and-beats grid, 20 to 999 BPM.
    SetTempo {
        bpm: f64,
    },
    /// Master volume in dB, -96 (silence) to +12.
    SetMasterGain {
        gain_db: f32,
    },
    /// A new empty automation lane under a track, or at the bottom of the
    /// timeline.
    AddAutomationLane {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        under: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Move a lane under another track (below the lanes there), or to the
    /// bottom.
    MoveAutomationLane {
        lane: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        under: Option<u64>,
    },
    /// Rename a lane, or turn it on or off: off, its clips do nothing.
    SetAutomationLane {
        lane: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<bool>,
    },
    /// A lane and the clips on it.
    DeleteAutomationLane {
        lane: u64,
    },
    /// A clip that drives `target` over timeline frames `start` to `start +
    /// length`: flat at the control's own value, or along `points` (see
    /// [`AutoPoint`]). It goes on `lane`, or left out on a free lane under
    /// the control's track, made if need be (at the bottom for the master
    /// and mixer-only channels). Clips on a lane never overlap: where it
    /// would, it goes to the nearest free lane below, or a new one.
    AddAutomation {
        target: Target,
        start: u64,
        length: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lane: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        points: Option<Vec<AutoPoint>>,
    },
    /// Replace an automation clip's whole curve, at least one point. They
    /// are sorted, and values clamped.
    SetAutomation {
        clip: u64,
        points: Vec<AutoPoint>,
    },
    /// Point an automation clip at another control.
    SetAutomationTarget {
        clip: u64,
        target: Target,
    },
    /// Move an automation clip in time, and to another lane; it makes room
    /// for itself as [`Command::AddAutomation`] does.
    MoveAutomation {
        clip: u64,
        start: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lane: Option<u64>,
    },
    /// Crop or extend an automation clip, as far as its neighbours on the
    /// lane. The curve stays put in time: hidden points are kept, and it is
    /// flat past its ends.
    TrimAutomation {
        clip: u64,
        start: u64,
        length: u64,
    },
    /// Cut an automation clip in two at timeline frame `at`; both halves
    /// play as before.
    SplitAutomation {
        clip: u64,
        at: u64,
    },
    /// Copy an automation clip to just after itself. The copy's curve is
    /// its own.
    DuplicateAutomation {
        clip: u64,
    },
    DeleteAutomation {
        clip: u64,
    },
    /// Several edits as one: all apply or none do. `label` names the step
    /// in the history ("Envelope: Swell", "AI: build riser").
    Batch {
        commands: Vec<Command>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// A command that does not fit the project. The message is for people and
/// agents alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError(pub String);

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CommandError {}

fn yes() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Loudest a send goes.
pub const MAX_SEND_DB: f32 = 6.0;

pub const MIN_GAIN_DB: f32 = -96.0;
pub const MAX_GAIN_DB: f32 = 24.0;
/// Loudest a track fader goes.
pub const MAX_TRACK_DB: f32 = 12.0;

/// dB to linear; [`MIN_GAIN_DB`] and below is silence, 0 dB is exactly 1.
pub fn db_to_gain(db: f32) -> f32 {
    if db <= MIN_GAIN_DB {
        0.0
    } else if db == 0.0 {
        1.0
    } else {
        10f32.powf(db / 20.0)
    }
}

pub fn gain_to_db(gain: f32) -> f32 {
    if gain <= 0.0 {
        MIN_GAIN_DB
    } else if gain == 1.0 {
        0.0
    } else {
        (20.0 * gain.log10()).max(MIN_GAIN_DB)
    }
}

fn err<T>(msg: impl Into<String>) -> Result<T, CommandError> {
    Err(CommandError(msg.into()))
}

fn finite(v: f32, what: &str) -> Result<f32, CommandError> {
    if v.is_finite() {
        Ok(v)
    } else {
        err(format!("{what} must be a number"))
    }
}

impl Command {
    /// What the edit is called in the history.
    pub fn label(&self) -> String {
        let s = match self {
            Command::TrimClip { .. } => "Trim clip",
            Command::MoveClip { .. } => "Move clip",
            Command::SetClipGain { .. } => "Clip gain",
            Command::SetClipFades { .. } => "Fades",
            Command::ReverseClip { reversed: true, .. } => "Reverse clip",
            Command::ReverseClip { .. } => "Play clip forwards",
            Command::SetEnvelope { .. } => "Envelope",
            Command::StretchClip { .. } => "Stretch clip",
            Command::SetClipPitch { .. } => "Pitch",
            Command::AddClip { .. } => "Add clip",
            Command::DeleteClip { .. } => "Delete clip",
            Command::SplitClip { .. } => "Split clip",
            Command::DuplicateClip { .. } => "Duplicate clip",
            Command::AddTrack { .. } => "Add track",
            Command::DeleteTrack { .. } => "Delete track",
            Command::DuplicateTrack { .. } => "Duplicate channel",
            Command::SetTrackLane { lane: true, .. } => "Show in timeline",
            Command::SetTrackLane { .. } => "Hide from timeline",
            Command::AddDevice { kind, .. } => return format!("Add {}", kind.name()),
            Command::SetDevice {
                params: None,
                on: Some(true),
                ..
            } => "Device on",
            Command::SetDevice {
                params: None,
                on: Some(false),
                ..
            } => "Bypass device",
            Command::SetDevice {
                params: Some(p), ..
            } => p.kind().name(),
            Command::SetDevice { .. } => "Device",
            Command::MoveDevice { .. } => "Move device",
            Command::CopyDevice { .. } => "Copy device",
            Command::RemoveDevice { .. } => "Delete device",
            Command::SetSidechain { .. } => "Sidechain",
            Command::SetSend { .. } => "Send",
            Command::RemoveSend { .. } => "Remove send",
            Command::RenameTrack { .. } => "Rename track",
            Command::SetTrackMix {
                gain_db,
                pan,
                muted,
                solo,
                ..
            } => match (gain_db, pan, muted, solo) {
                (Some(_), None, None, None) => "Track volume",
                (None, Some(_), None, None) => "Pan",
                (None, None, Some(true), None) => "Mute",
                (None, None, Some(false), None) => "Unmute",
                (None, None, None, Some(true)) => "Solo",
                (None, None, None, Some(false)) => "Unsolo",
                _ => "Track mix",
            },
            Command::SetTrackEq { .. } => "EQ",
            Command::SetMasterGain { .. } => "Master volume",
            Command::SetTempo { .. } => "Tempo",
            Command::MoveTrack { .. } => "Move track",
            Command::SetTrackColor { .. } => "Track colour",
            Command::SetTrackCategory { .. } => "Track category",
            Command::AddAutomationLane { .. } => "Add automation lane",
            Command::MoveAutomationLane { .. } => "Move automation lane",
            Command::SetAutomationLane {
                name: None,
                on: Some(true),
                ..
            } => "Automation lane on",
            Command::SetAutomationLane {
                name: None,
                on: Some(false),
                ..
            } => "Automation lane off",
            Command::SetAutomationLane { .. } => "Rename automation lane",
            Command::DeleteAutomationLane { .. } => "Delete automation lane",
            Command::AddAutomation { .. } => "Automate",
            Command::SetAutomation { .. } => "Automation",
            Command::SetAutomationTarget { .. } => "Automation target",
            Command::MoveAutomation { .. } => "Move automation",
            Command::TrimAutomation { .. } => "Trim automation",
            Command::SplitAutomation { .. } => "Split automation",
            Command::DuplicateAutomation { .. } => "Duplicate automation",
            Command::DeleteAutomation { .. } => "Delete automation",
            Command::Batch { label: Some(l), .. } => return l.clone(),
            Command::Batch { commands, .. } => {
                let Some(first) = commands.first() else {
                    return "Edit".into();
                };
                let l = first.label();
                if commands.iter().all(|c| c.label() == l) {
                    return if commands.len() > 1 {
                        format!("{l} ×{}", commands.len())
                    } else {
                        l
                    };
                }
                "Edit"
            }
        };
        s.into()
    }

    /// Whether it moves an automation clip, which other clips can divert to
    /// another lane.
    pub(crate) fn moves_automation(&self) -> bool {
        match self {
            Command::MoveAutomation { .. } => true,
            Command::Batch { commands, .. } => commands.iter().any(Command::moves_automation),
            _ => false,
        }
    }

    /// The label, with the control an automation edit is about: "Automate
    /// Reverb Mix", "Automation: Reverb Mix". `project` is the one before
    /// the edit.
    pub fn label_in(&self, project: &Project) -> String {
        let of_clip = |id: u64| {
            project
                .automation_clips()
                .find(|(_, c)| c.id == id)
                .map(|(_, c)| c.target)
        };
        let (target, sep) = match self {
            Command::AddAutomation { target, .. } => (Some(*target), " "),
            Command::SetAutomationTarget { target, .. } => (Some(*target), ": "),
            Command::SetAutomation { clip, .. }
            | Command::MoveAutomation { clip, .. }
            | Command::TrimAutomation { clip, .. }
            | Command::SplitAutomation { clip, .. }
            | Command::DuplicateAutomation { clip }
            | Command::DeleteAutomation { clip } => (of_clip(*clip), ": "),
            _ => (None, ""),
        };
        match target.and_then(|t| project.target_name(t)) {
            Some(name) => format!("{}{sep}{}", self.label(), name.join(" ")),
            None => self.label(),
        }
    }

    pub fn apply(&self, project: &Project) -> Result<Project, CommandError> {
        let mut p = project.clone();
        self.apply_in_place(&mut p)?;
        Ok(p)
    }

    pub(crate) fn apply_in_place(&self, p: &mut Project) -> Result<(), CommandError> {
        // Whatever was worked out for the project no longer holds.
        p.worked_out = Default::default();
        match self {
            Command::TrimClip {
                clip,
                start,
                offset,
                len,
            } => {
                let (start, offset, len) = (*start, *offset, *len);
                let clip = clip_mut(p, *clip)?;
                let frames = clip.source.frames();
                if len == 0 {
                    return err("a clip can't be trimmed to nothing");
                }
                // A stretched clip's end rounds to whole frames, so allow
                // a frame of slack per source frame and trim it off.
                let max = clip.max_len(offset);
                let slack = clip.stretch.ceil() as u64 - 1;
                if offset >= frames || len > max + slack {
                    return err(format!(
                        "trim from {offset} for {len} frames runs past the source's {frames} frames"
                    ));
                }
                let len = len.min(max).max(1);
                if start.checked_add(len).is_none() {
                    return err("the clip would end past the end of time");
                }
                clip.start = start;
                clip.offset = offset;
                clip.len = len;
                fit_fades(clip);
            }
            Command::MoveClip { clip, track, start } => {
                let to = track_index(p, *track)?;
                let (from, i) = clip_index(p, *clip)?;
                if start.checked_add(p.tracks[from].clips[i].len).is_none() {
                    return err("the clip would end past the end of time");
                }
                let mut c = p.tracks[from].clips.remove(i);
                c.start = *start;
                p.tracks[to].clips.push(c);
            }
            Command::SetClipGain { clip, gain_db } => {
                let db = finite(*gain_db, "gain")?;
                clip_mut(p, *clip)?.gain = db_to_gain(db.clamp(MIN_GAIN_DB, MAX_GAIN_DB));
            }
            Command::SetClipFades {
                clip,
                fade_in,
                fade_out,
                curve_in,
                curve_out,
            } => {
                let clip = clip_mut(p, *clip)?;
                clip.fade_in = *fade_in;
                clip.fade_out = *fade_out;
                if let Some(c) = curve_in {
                    clip.fade_in_curve = *c;
                }
                if let Some(c) = curve_out {
                    clip.fade_out_curve = *c;
                }
                fit_fades(clip);
            }
            Command::ReverseClip { clip, reversed } => {
                let rate = p.sample_rate;
                let c = clip_mut(p, *clip)?;
                if c.reversed != *reversed {
                    c.reverse();
                    c.retime(rate, None);
                }
            }
            Command::SetEnvelope { clip, points } => {
                let clip = clip_mut(p, *clip)?;
                let frames = clip.source.frames();
                let mut pts = Vec::with_capacity(points.len());
                for pt in points {
                    let gain = finite(pt.gain, "an envelope gain")?;
                    if pt.at >= frames {
                        return err(format!(
                            "envelope point at {} is past the source's {frames} frames",
                            pt.at
                        ));
                    }
                    if !pt.tension.is_finite() {
                        return err("an envelope tension must be a number");
                    }
                    pts.push(EnvPoint {
                        gain: gain.clamp(0.0, ENV_MAX),
                        ..pt.tidy()
                    });
                }
                pts.sort_by_key(|pt| pt.at);
                clip.envelope = pts.into();
            }
            Command::StretchClip {
                clip,
                stretch,
                start,
            } => {
                let rate = p.sample_rate;
                if !stretch.is_finite() {
                    return err("stretch must be a number");
                }
                let s = stretch.clamp(MIN_STRETCH, MAX_STRETCH);
                let c = clip_mut(p, *clip)?;
                let k = s / c.stretch;
                let scale = |v: u64| (v as f64 * k).round() as u64;
                c.stretch = s;
                c.len = scale(c.len).clamp(1, c.max_len(c.offset).max(1));
                c.fade_in = scale(c.fade_in);
                c.fade_out = scale(c.fade_out);
                if let Some(start) = start {
                    c.start = *start;
                }
                if c.start.checked_add(c.len).is_none() {
                    return err("the clip would end past the end of time");
                }
                fit_fades(c);
                c.retime(rate, None);
            }
            Command::SetClipPitch { clip, semitones } => {
                let rate = p.sample_rate;
                let st = finite(*semitones, "pitch")?.clamp(-MAX_PITCH, MAX_PITCH);
                let c = clip_mut(p, *clip)?;
                if c.pitch != st {
                    c.pitch = st;
                    c.retime(rate, None);
                }
            }
            Command::AddClip {
                source,
                track,
                start,
            } => {
                let t = track_index(p, *track)?;
                let src = p
                    .source(*source)
                    .cloned()
                    .ok_or_else(|| CommandError(format!("no source {source}")))?;
                if start.checked_add(src.frames()).is_none() {
                    return err("the clip would end past the end of time");
                }
                let id = p.new_id();
                p.tracks[t].clips.push(Clip {
                    id,
                    ..Clip::new(src, *start)
                });
            }
            Command::DeleteClip { clip } => {
                let (t, i) = clip_index(p, *clip)?;
                p.tracks[t].clips.remove(i);
            }
            Command::SplitClip { clip, at } => {
                let (t, i) = clip_index(p, *clip)?;
                let c = &p.tracks[t].clips[i];
                if *at < c.start + MIN_CLIP || *at + MIN_CLIP > c.end() {
                    return err("split inside the clip, away from its edges");
                }
                let head = at - c.start;
                let mut left = c.clone();
                let mut right = c.clone();
                left.len = head;
                left.fade_out = 0;
                right.start = *at;
                right.offset = c.source_at(head);
                right.len -= head;
                right.fade_in = 0;
                right.id = p.new_id();
                fit_fades(&mut left);
                fit_fades(&mut right);
                let clips = &mut p.tracks[t].clips;
                clips[i] = left;
                clips.insert(i + 1, right);
            }
            Command::DuplicateClip { clip } => {
                let (t, i) = clip_index(p, *clip)?;
                let mut c = p.tracks[t].clips[i].clone();
                if c.end().checked_add(c.len).is_none() {
                    return err("the copy would end past the end of time");
                }
                c.start = c.end();
                c.id = p.new_id();
                p.tracks[t].clips.insert(i + 1, c);
            }
            Command::AddTrack { name, lane } => {
                let id = p.new_id();
                p.tracks.push(Track {
                    id,
                    name: name.clone(),
                    lane: *lane,
                    ..Track::default()
                });
            }
            Command::DeleteTrack { track } => {
                let t = track_index(p, *track)?;
                let id = p.tracks.remove(t).id;
                unlink(p, id);
                automation::unhook(p, id);
            }
            Command::DuplicateTrack { track } => {
                let t = track_index(p, *track)?;
                let src = p.tracks[t].clone();
                let id = p.new_id();
                let chain = src.chain.iter().map(|d| d.copy(p.new_id())).collect();
                let name = copy_name(p, &src.name);
                p.tracks.insert(
                    t + 1,
                    Track {
                        id,
                        name,
                        clips: Vec::new(),
                        chain,
                        solo: false,
                        ..src
                    },
                );
            }
            Command::SetTrackLane { track, lane } => {
                let t = track_index(p, *track)?;
                p.tracks[t].lane = *lane;
            }
            Command::AddDevice {
                channel,
                kind,
                index,
                params,
            } => {
                let rate = p.sample_rate;
                let params = params.clone().unwrap_or(DeviceParams::default_for(*kind));
                if params.kind() != *kind {
                    return err("the settings are for another kind of device");
                }
                let id = p.new_id();
                let chain = chain_mut(p, *channel)?;
                if chain.len() >= MAX_DEVICES {
                    return err(format!("a chain holds at most {MAX_DEVICES} devices"));
                }
                let at = index.unwrap_or(chain.len()).min(chain.len());
                chain.insert(at, Device::new(id, params, rate));
            }
            Command::SetDevice { device, params, on } => {
                let rate = p.sample_rate;
                let (c, i) = device_index(p, *device)?;
                let d = &mut chain_mut(p, c)?[i];
                if let Some(params) = params {
                    if !d.set_params(params.clone(), rate) {
                        return err(format!(
                            "device {device} is a {}, not a {}",
                            d.kind().name(),
                            params.kind().name()
                        ));
                    }
                }
                if let Some(on) = on {
                    d.on = *on;
                }
            }
            Command::MoveDevice {
                device,
                channel,
                index,
            }
            | Command::CopyDevice {
                device,
                channel,
                index,
            } => {
                let copy = matches!(self, Command::CopyDevice { .. });
                let (c, i) = device_index(p, *device)?;
                chain_mut(p, *channel)?;
                let mut d = chain_mut(p, c)?[i].clone();
                if let Some(src) = d.sidechain {
                    if p.would_loop(src, *channel) {
                        d.sidechain = None;
                    }
                }
                if copy {
                    d = d.copy(p.new_id());
                } else {
                    chain_mut(p, c)?.remove(i);
                }
                let to = chain_mut(p, *channel)?;
                if to.len() >= MAX_DEVICES && (copy || c != *channel) {
                    return err(format!("a chain holds at most {MAX_DEVICES} devices"));
                }
                let at = (*index).min(to.len());
                to.insert(at, d);
            }
            Command::RemoveDevice { device } => {
                let (c, i) = device_index(p, *device)?;
                chain_mut(p, c)?.remove(i);
                automation::prune(p);
            }
            Command::SetSidechain { device, from } => {
                let (c, i) = device_index(p, *device)?;
                if !chain_mut(p, c)?[i].kind().has_sidechain() {
                    return err("this device has no sidechain input");
                }
                if let Some(src) = from {
                    track_index(p, *src)?;
                    if p.would_loop(*src, c) {
                        return err(loop_message(p, *src, c));
                    }
                }
                chain_mut(p, c)?[i].sidechain = *from;
            }
            Command::SetSend { from, to, gain_db } => {
                let db = finite(*gain_db, "send level")?.clamp(MIN_GAIN_DB, MAX_SEND_DB);
                let f = track_index(p, *from)?;
                if *to != MASTER {
                    track_index(p, *to)?;
                }
                let gain = db_to_gain(db);
                let sends = &mut p.tracks[f].sends;
                if let Some(s) = sends.iter_mut().find(|s| s.to == *to) {
                    s.gain = gain;
                } else {
                    if p.would_loop(*from, *to) {
                        return err(loop_message(p, *from, *to));
                    }
                    p.tracks[f].sends.push(Send { to: *to, gain });
                }
            }
            Command::RemoveSend { from, to } => {
                let f = track_index(p, *from)?;
                let sends = &mut p.tracks[f].sends;
                let before = sends.len();
                sends.retain(|s| s.to != *to);
                if sends.len() == before {
                    return err(format!("channel {from} doesn't send to {to}"));
                }
                automation::prune(p);
            }
            Command::RenameTrack { track, name } => {
                let t = track_index(p, *track)?;
                p.tracks[t].name = name.trim().to_string();
            }
            Command::SetTrackMix {
                track,
                gain_db,
                pan,
                muted,
                solo,
            } => {
                let t = track_index(p, *track)?;
                let tr = &mut p.tracks[t];
                if let Some(db) = gain_db {
                    let db = finite(*db, "volume")?;
                    tr.gain = db_to_gain(db.clamp(MIN_GAIN_DB, MAX_TRACK_DB));
                }
                if let Some(pan) = pan {
                    tr.pan = finite(*pan, "pan")?.clamp(-1.0, 1.0);
                }
                if let Some(m) = muted {
                    tr.muted = *m;
                }
                if let Some(s) = solo {
                    tr.solo = *s;
                }
            }
            Command::SetTrackEq {
                track,
                bands,
                bypass,
            } => {
                if bands.len() > MAX_BANDS {
                    return err(format!("an EQ holds at most {MAX_BANDS} bands"));
                }
                let rate = p.sample_rate;
                let t = track_index(p, *track)?;
                let params = DeviceParams::eq(bands);
                let i = match p.tracks[t]
                    .chain
                    .iter()
                    .position(|d| d.kind() == DeviceKind::Eq)
                {
                    Some(i) => i,
                    None => {
                        if p.tracks[t].chain.len() >= MAX_DEVICES {
                            return err(format!("a chain holds at most {MAX_DEVICES} devices"));
                        }
                        let id = p.new_id();
                        let d = Device::new(id, params.clone(), rate);
                        p.tracks[t].chain.insert(0, d);
                        0
                    }
                };
                let d = &mut p.tracks[t].chain[i];
                d.set_params(params, rate);
                if let Some(b) = bypass {
                    d.on = !b;
                }
            }
            Command::MoveTrack { track, index } => {
                let from = track_index(p, *track)?;
                let t = p.tracks.remove(from);
                let to = (*index).min(p.tracks.len());
                p.tracks.insert(to, t);
            }
            Command::SetTrackColor { track, color } => {
                let i = track_index(p, *track)?;
                p.tracks[i].color = *color;
            }
            Command::SetTrackCategory { track, category } => {
                let i = track_index(p, *track)?;
                if let Some(c) = category {
                    if crate::category::name(c).is_none() {
                        return err(format!("no category {c:?}"));
                    }
                }
                crate::category::set(&mut p.tracks, i, category.as_deref());
            }
            Command::AddAutomationLane { under, name } => {
                automation::add_lane(p, *under, name.as_deref())?;
            }
            Command::MoveAutomationLane { lane, under } => {
                automation::move_lane(p, *lane, *under)?;
            }
            Command::SetAutomationLane { lane, name, on } => {
                automation::set_lane(p, *lane, name.as_deref(), *on)?;
            }
            Command::DeleteAutomationLane { lane } => automation::delete_lane(p, *lane)?,
            Command::AddAutomation {
                target,
                start,
                length,
                lane,
                points,
            } => automation::add(p, *target, *start, *length, *lane, points.as_deref())?,
            Command::SetAutomation { clip, points } => automation::set_points(p, *clip, points)?,
            Command::SetAutomationTarget { clip, target } => {
                automation::set_target(p, *clip, *target)?;
            }
            Command::MoveAutomation { clip, start, lane } => {
                automation::move_clip(p, *clip, *start, *lane)?;
            }
            Command::TrimAutomation {
                clip,
                start,
                length,
            } => automation::trim(p, *clip, *start, *length)?,
            Command::SplitAutomation { clip, at } => automation::split(p, *clip, *at)?,
            Command::DuplicateAutomation { clip } => automation::duplicate(p, *clip)?,
            Command::DeleteAutomation { clip } => automation::delete(p, *clip)?,
            Command::SetTempo { bpm } => {
                if !bpm.is_finite() {
                    return err("tempo must be a number");
                }
                p.bpm = bpm.clamp(MIN_BPM, MAX_BPM);
            }
            Command::SetMasterGain { gain_db } => {
                let db = finite(*gain_db, "master volume")?;
                p.master_gain = db_to_gain(db.clamp(MIN_GAIN_DB, MAX_TRACK_DB));
            }
            Command::Batch { commands, .. } => {
                for c in commands {
                    c.apply_in_place(p)?;
                }
            }
        }
        Ok(())
    }
}

/// The chain of channel `id`; 0 is the master's.
fn chain_mut(p: &mut Project, id: u64) -> Result<&mut Vec<Device>, CommandError> {
    p.chain_mut(id)
        .ok_or_else(|| CommandError(format!("no channel {id}")))
}

/// The channel holding device `id` (0 for the master) and its position.
fn device_index(p: &Project, id: u64) -> Result<(u64, usize), CommandError> {
    if let Some(i) = p.master_chain.iter().position(|d| d.id == id) {
        return Ok((MASTER, i));
    }
    p.tracks
        .iter()
        .find_map(|t| t.chain.iter().position(|d| d.id == id).map(|i| (t.id, i)))
        .ok_or_else(|| CommandError(format!("no device {id}")))
}

/// A channel's name, or "Master".
fn channel_name(p: &Project, id: u64) -> String {
    if id == MASTER {
        return "Master".into();
    }
    p.track(id)
        .map_or_else(|| format!("channel {id}"), |t| t.name.clone())
}

fn loop_message(p: &Project, from: u64, to: u64) -> String {
    if from == to {
        return format!("{} can't feed itself", channel_name(p, from));
    }
    format!(
        "that would make a loop: {} already feeds {}",
        channel_name(p, to),
        channel_name(p, from)
    )
}

/// Takes deleted channel `id` out of the routing: sends into it and
/// sidechains from it go, and a channel left with no output falls back to
/// the master.
fn unlink(p: &mut Project, id: u64) {
    for t in &mut p.tracks {
        let had = !t.sends.is_empty();
        t.sends.retain(|s| s.to != id);
        if had && t.sends.is_empty() {
            t.sends.push(Send::master());
        }
        for d in &mut t.chain {
            if d.sidechain == Some(id) {
                d.sidechain = None;
            }
        }
    }
    for d in &mut p.master_chain {
        if d.sidechain == Some(id) {
            d.sidechain = None;
        }
    }
}

/// "Kick 2" for a copy of "Kick", or the next free number.
fn copy_name(p: &Project, name: &str) -> String {
    let base = name
        .rsplit_once(' ')
        .filter(|(_, n)| n.parse::<u32>().is_ok())
        .map_or(name, |(b, _)| b);
    (2..)
        .map(|k| format!("{base} {k}"))
        .find(|n| !p.tracks.iter().any(|t| &t.name == n))
        .unwrap_or_default()
}

fn track_index(p: &Project, id: u64) -> Result<usize, CommandError> {
    p.tracks
        .iter()
        .position(|t| t.id == id)
        .ok_or_else(|| CommandError(format!("no track {id}")))
}

/// Track index and position of clip `id`.
fn clip_index(p: &Project, id: u64) -> Result<(usize, usize), CommandError> {
    p.tracks
        .iter()
        .enumerate()
        .find_map(|(t, track)| track.clips.iter().position(|c| c.id == id).map(|i| (t, i)))
        .ok_or_else(|| CommandError(format!("no clip {id}")))
}

fn clip_mut(p: &mut Project, id: u64) -> Result<&mut Clip, CommandError> {
    let (t, i) = clip_index(p, id)?;
    Ok(&mut p.tracks[t].clips[i])
}

/// Shortens fades that no longer fit, the fade-out first.
pub(crate) fn fit_fades(clip: &mut Clip) {
    clip.fade_in = clip.fade_in.min(clip.len);
    clip.fade_out = clip.fade_out.min(clip.len - clip.fade_in);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::model::Source;

    /// Track 1 holds clip 2 (source 3, 1000 frames); track 4 is empty.
    fn project() -> Project {
        let src = Arc::new(Source::new(1, vec![0.0; 1000]).with_id(3));
        let mut p = Project::new(48_000);
        p.tracks = vec![
            Track {
                id: 1,
                clips: vec![Clip {
                    id: 2,
                    ..Clip::new(src.clone(), 0)
                }],
                ..Track::default()
            },
            Track {
                id: 4,
                ..Track::default()
            },
        ];
        p.sources = vec![src];
        p.next_id = 5;
        p
    }

    fn clip(p: &Project, id: u64) -> &Clip {
        p.clip(id).unwrap().1
    }

    #[test]
    fn trim_checks_bounds_and_keeps_fades_inside() {
        let p = Command::SetClipFades {
            clip: 2,
            fade_in: 400,
            fade_out: 400,
            curve_in: None,
            curve_out: None,
        }
        .apply(&project())
        .unwrap();
        let trim = |offset, len| Command::TrimClip {
            clip: 2,
            start: offset,
            offset,
            len,
        };
        let q = trim(100, 500).apply(&p).unwrap();
        let c = clip(&q, 2);
        assert_eq!((c.start, c.offset, c.len), (100, 100, 500));
        assert_eq!((c.fade_in, c.fade_out), (400, 100));
        assert!(trim(900, 101).apply(&p).is_err());
        assert!(trim(0, 0).apply(&p).is_err());
        assert!(trim(u64::MAX, 2).apply(&p).is_err());
    }

    #[test]
    fn gain_is_exact_at_zero_db_and_clamped() {
        let p = project();
        let g = |db| {
            clip(
                &Command::SetClipGain {
                    clip: 2,
                    gain_db: db,
                }
                .apply(&p)
                .unwrap(),
                2,
            )
            .gain
        };
        assert_eq!(g(0.0), 1.0);
        assert_eq!(g(-200.0), 0.0);
        assert!((g(6.0) - 1.995).abs() < 1e-3);
        assert!((g(100.0) - db_to_gain(MAX_GAIN_DB)).abs() < 1e-6);
        assert!(Command::SetClipGain {
            clip: 2,
            gain_db: f32::NAN
        }
        .apply(&p)
        .is_err());
    }

    #[test]
    fn moves_clips_between_tracks() {
        let p = Command::MoveClip {
            clip: 2,
            track: 4,
            start: 300,
        }
        .apply(&project())
        .unwrap();
        assert!(p.tracks[0].clips.is_empty());
        assert_eq!(p.tracks[1].clips[0].start, 300);
        assert!(Command::MoveClip {
            clip: 2,
            track: 9,
            start: 0
        }
        .apply(&p)
        .is_err());
    }

    #[test]
    fn split_and_duplicate_make_new_clips() {
        let p = Command::Batch {
            label: None,
            commands: vec![
                Command::SetClipFades {
                    clip: 2,
                    fade_in: 100,
                    fade_out: 100,
                    curve_in: None,
                    curve_out: None,
                },
                Command::SplitClip { clip: 2, at: 400 },
            ],
        }
        .apply(&project())
        .unwrap();
        let clips = &p.tracks[0].clips;
        assert_eq!(clips.len(), 2);
        assert_eq!(
            (
                clips[0].id,
                clips[0].len,
                clips[0].fade_in,
                clips[0].fade_out
            ),
            (2, 400, 100, 0)
        );
        assert_eq!(
            (clips[1].id, clips[1].start, clips[1].offset, clips[1].len),
            (5, 400, 400, 600)
        );
        assert_eq!((clips[1].fade_in, clips[1].fade_out), (0, 100));
        assert!(Command::SplitClip { clip: 2, at: 2 }.apply(&p).is_err());

        let q = Command::DuplicateClip { clip: 5 }.apply(&p).unwrap();
        let copy = &q.tracks[0].clips[2];
        assert_eq!((copy.id, copy.start, copy.offset), (6, 1000, 400));
        assert_eq!(q.next_id, 7);
    }

    #[test]
    fn a_failed_batch_changes_nothing() {
        let p = project();
        let bad = Command::Batch {
            label: None,
            commands: vec![
                Command::DeleteClip { clip: 2 },
                Command::DeleteClip { clip: 2 },
            ],
        };
        assert!(bad.apply(&p).is_err());
        assert!(Command::AddClip {
            source: 3,
            track: 4,
            start: 10
        }
        .apply(&p)
        .is_ok_and(|q| q.tracks[1].clips[0].id == 5));
        assert!(Command::AddClip {
            source: 8,
            track: 4,
            start: 10
        }
        .apply(&p)
        .is_err());
    }

    #[test]
    fn envelopes_are_sorted_and_clamped() {
        let p = Command::SetEnvelope {
            clip: 2,
            points: vec![EnvPoint::new(500, 0.0), EnvPoint::new(100, 9.0)],
        }
        .apply(&project())
        .unwrap();
        let c = clip(&p, 2);
        assert_eq!(
            &c.envelope[..],
            &[EnvPoint::new(100, ENV_MAX), EnvPoint::new(500, 0.0)]
        );
        assert_eq!(c.envelope_at(0, 0.0), ENV_MAX as f64);
        assert_eq!(c.envelope_at(300, 0.0), ENV_MAX as f64 / 2.0);
        assert_eq!(c.envelope_at(900, 0.0), 0.0);
        assert!(Command::SetEnvelope {
            clip: 2,
            points: vec![EnvPoint::new(1000, 1.0)]
        }
        .apply(&p)
        .is_err());
    }

    #[test]
    fn an_envelope_takes_shapes_and_keeps_them_in_range() {
        let cmd: Command = serde_json::from_str(
            r#"{"type":"set_envelope","clip":2,"points":[
                {"at":0,"gain":1.0,"shape":"stairs","steps":99,"mirrored":true},
                {"at":500,"gain":0.0,"tension":-3,"mirrored":true},
                {"at":900,"gain":1.0}]}"#,
        )
        .unwrap();
        let p = cmd.apply(&project()).unwrap();
        let e = &clip(&p, 2).envelope;
        assert_eq!((e[0].steps, e[0].mirrored), (32, true));
        // Only jumps can be mirrored: a curve's mirror image is a tension.
        assert_eq!((e[1].tension, e[1].mirrored), (-1.0, false));
        assert_eq!(e[2], EnvPoint::new(900, 1.0));
        let bad = Command::SetEnvelope {
            clip: 2,
            points: vec![EnvPoint {
                tension: f64::NAN,
                ..EnvPoint::new(0, 1.0)
            }],
        };
        assert!(bad.apply(&p).is_err());
    }

    #[test]
    fn track_mix_changes_only_what_it_names() {
        let p = Command::SetTrackMix {
            track: 1,
            gain_db: Some(-6.0),
            pan: Some(-3.0),
            muted: None,
            solo: Some(true),
        }
        .apply(&project())
        .unwrap();
        let t = &p.tracks[0];
        assert!((t.gain - 0.501).abs() < 1e-3);
        assert_eq!((t.pan, t.muted, t.solo), (-1.0, false, true));
        assert!(!p.audible(&p.tracks[1]));
        let (l, r) = t.side_gains();
        assert_eq!((l, r), (t.gain, 0.0));
    }

    #[test]
    fn serializes_for_agents() {
        let c = Command::SetClipGain {
            clip: 2,
            gain_db: -3.0,
        };
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(json, r#"{"type":"set_clip_gain","clip":2,"gain_db":-3.0}"#);
        assert_eq!(serde_json::from_str::<Command>(&json).unwrap(), c);
        let mix: Command =
            serde_json::from_str(r#"{"type":"set_track_mix","track":1,"muted":true}"#).unwrap();
        assert!(mix.apply(&project()).unwrap().tracks[0].muted);
    }

    #[test]
    fn stretch_scales_the_clip_and_keeps_its_audio() {
        let p = Command::SetClipFades {
            clip: 2,
            fade_in: 100,
            fade_out: 200,
            curve_in: None,
            curve_out: None,
        }
        .apply(&project())
        .unwrap();
        let p = Command::StretchClip {
            clip: 2,
            stretch: 2.0,
            start: Some(50),
        }
        .apply(&p)
        .unwrap();
        let c = clip(&p, 2);
        assert_eq!(
            (c.start, c.len, c.fade_in, c.fade_out),
            (50, 2000, 200, 400)
        );
        assert_eq!(c.audio.as_ref().unwrap().frames(), 2000);
        // Trims are in timeline frames and stop at the source's end.
        let trim = |offset, len| Command::TrimClip {
            clip: 2,
            start: 0,
            offset,
            len,
        };
        assert!(trim(500, 1000).apply(&p).is_ok());
        assert!(trim(500, 1002).apply(&p).is_err());
        assert_eq!(clip(&trim(500, 1001).apply(&p).unwrap(), 2).len, 1000);
        // A split keeps both halves on the same audio.
        let q = Command::SplitClip { clip: 2, at: 1050 }.apply(&p).unwrap();
        let right = &q.tracks[0].clips[1];
        assert_eq!((right.offset, right.len), (500, 1000));
        assert!(Arc::ptr_eq(
            right.audio.as_ref().unwrap(),
            clip(&q, 2).audio.as_ref().unwrap()
        ));
        // Back to 1 drops the stretched audio.
        let r = Command::StretchClip {
            clip: 2,
            stretch: 1.0,
            start: None,
        }
        .apply(&p)
        .unwrap();
        assert_eq!((clip(&r, 2).len, clip(&r, 2).audio.is_none()), (1000, true));
        assert!(Command::StretchClip {
            clip: 2,
            stretch: f64::NAN,
            start: None
        }
        .apply(&p)
        .is_err());
    }

    #[test]
    fn pitch_keeps_the_length() {
        let p = Command::SetClipPitch {
            clip: 2,
            semitones: 40.0,
        }
        .apply(&project())
        .unwrap();
        let c = clip(&p, 2);
        assert_eq!((c.pitch, c.len), (24.0, 1000));
        assert_eq!(c.audio.as_ref().unwrap().frames(), 1000);
    }

    #[test]
    fn track_eq_is_replaced_and_capped() {
        let bell = EqBand {
            kind: crate::eq::BandKind::Bell,
            freq: 1000.0,
            gain_db: 3.0,
            q: 1.0,
            slope: 12,
            on: true,
        };
        let set = |n: usize, bypass| Command::SetTrackEq {
            track: 1,
            bands: vec![bell; n],
            bypass,
        };
        let eq = |p: &Project| p.tracks[0].chain[0].clone();
        let p = set(2, None).apply(&project()).unwrap();
        assert_eq!(p.tracks[0].chain.len(), 1);
        assert_eq!(eq(&p).eq_filters().unwrap().bands().len(), 2);
        assert!(eq(&p).active());
        let q = set(2, Some(true)).apply(&p).unwrap();
        assert!(!eq(&q).active() && !eq(&q).on);
        // Bypass stays when left out, and the same device is used.
        let r = set(1, None).apply(&q).unwrap();
        assert!(!eq(&r).on && eq(&r).id == eq(&p).id && r.tracks[0].chain.len() == 1);
        assert!(set(MAX_BANDS + 1, None).apply(&p).is_err());
    }

    #[test]
    fn devices_are_added_moved_copied_and_removed() {
        let add = |channel, kind| Command::AddDevice {
            channel,
            kind,
            index: None,
            params: None,
        };
        let p = Command::Batch {
            commands: vec![
                add(1, DeviceKind::Eq),
                add(1, DeviceKind::Compressor),
                add(MASTER, DeviceKind::Utility),
            ],
            label: None,
        }
        .apply(&project())
        .unwrap();
        let ids: Vec<u64> = p.tracks[0].chain.iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![5, 6]);
        assert_eq!(p.master_chain[0].id, 7);
        // Reorder: the compressor first.
        let q = Command::MoveDevice {
            device: 6,
            channel: 1,
            index: 0,
        }
        .apply(&p)
        .unwrap();
        assert_eq!(q.tracks[0].chain[0].id, 6);
        // Copy the EQ onto track 4, then bypass and delete.
        let q = Command::CopyDevice {
            device: 5,
            channel: 4,
            index: 0,
        }
        .apply(&q)
        .unwrap();
        assert_eq!(q.tracks[1].chain[0].kind(), DeviceKind::Eq);
        assert_ne!(q.tracks[1].chain[0].id, 5);
        let q = Command::SetDevice {
            device: 5,
            params: None,
            on: Some(false),
        }
        .apply(&q)
        .unwrap();
        assert!(!q.tracks[0].chain[1].on);
        let q = Command::RemoveDevice { device: 5 }.apply(&q).unwrap();
        assert_eq!(q.tracks[0].chain.len(), 1);
        // The wrong kind of settings is refused.
        assert!(Command::SetDevice {
            device: 6,
            params: Some(DeviceParams::default_for(DeviceKind::Eq)),
            on: None,
        }
        .apply(&q)
        .is_err());
    }

    #[test]
    fn sends_and_sidechains_never_loop() {
        let send = |from, to| Command::SetSend {
            from,
            to,
            gain_db: -6.0,
        };
        // 1 → 4.
        let p = send(1, 4).apply(&project()).unwrap();
        assert_eq!(p.tracks[0].sends.len(), 2);
        assert!((gain_to_db(p.tracks[0].sends[1].gain) + 6.0).abs() < 1e-4);
        // 4 → 1 would loop, as would 1 → 1.
        let e = send(4, 1).apply(&p).unwrap_err();
        assert!(e.0.contains("loop"), "{e}");
        assert!(send(1, 1).apply(&p).is_err());
        // A compressor on 1 keyed by 4 would loop too; on 4 keyed by 1 is fine.
        let p = Command::Batch {
            commands: vec![
                Command::AddDevice {
                    channel: 1,
                    kind: DeviceKind::Compressor,
                    index: None,
                    params: None,
                },
                Command::AddDevice {
                    channel: 4,
                    kind: DeviceKind::Compressor,
                    index: None,
                    params: None,
                },
            ],
            label: None,
        }
        .apply(&p)
        .unwrap();
        let sc = |device, from| Command::SetSidechain {
            device,
            from: Some(from),
        };
        assert!(sc(5, 4).apply(&p).is_err());
        let q = sc(6, 1).apply(&p).unwrap();
        assert_eq!(q.tracks[1].chain[0].sidechain, Some(1));
        // Deleting 4 takes 1's send to it away; 1 still has the master.
        let r = Command::DeleteTrack { track: 4 }.apply(&q).unwrap();
        assert_eq!(r.tracks[0].sends, vec![Send::master()]);
        // A channel whose only send was to a deleted one falls back to the
        // master.
        let p = Command::Batch {
            commands: vec![
                send(1, 4),
                Command::RemoveSend {
                    from: 1,
                    to: MASTER,
                },
                Command::DeleteTrack { track: 4 },
            ],
            label: None,
        }
        .apply(&project())
        .unwrap();
        assert_eq!(p.tracks[0].sends, vec![Send::master()]);
        // Deleting a send can leave a channel with no output.
        let p = Command::RemoveSend {
            from: 4,
            to: MASTER,
        }
        .apply(&project())
        .unwrap();
        assert!(p.tracks[1].sends.is_empty());
    }

    #[test]
    fn channels_without_lanes_and_copies() {
        let p = Command::AddTrack {
            name: "Verb".into(),
            lane: false,
        }
        .apply(&project())
        .unwrap();
        assert!(!p.tracks[2].lane);
        let json = serde_json::to_value(Command::AddTrack {
            name: "T".into(),
            lane: true,
        })
        .unwrap();
        assert!(json.get("lane").is_none());
        let q = Command::Batch {
            commands: vec![
                Command::AddDevice {
                    channel: 1,
                    kind: DeviceKind::Utility,
                    index: None,
                    params: None,
                },
                Command::DuplicateTrack { track: 1 },
            ],
            label: None,
        }
        .apply(&project())
        .unwrap();
        let (a, b) = (&q.tracks[0], &q.tracks[1]);
        assert!(b.name.ends_with('2'));
        assert!(b.clips.is_empty() && b.chain.len() == 1 && b.chain[0].id != a.chain[0].id);
    }

    #[test]
    fn reverse_plays_the_same_audio_backwards() {
        // A ramp 0..1000, trimmed to frames 100..400 with a point at 150.
        let ramp: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        let mut p = project();
        let src = Arc::new(Source::new(1, ramp).with_id(3));
        p.sources = vec![src.clone()];
        {
            let c = &mut p.tracks[0].clips[0];
            c.source = src;
            c.start = 50;
            c.offset = 100;
            c.len = 300;
            c.envelope = vec![EnvPoint::new(150, 0.5)].into();
        }
        let rev = Command::ReverseClip {
            clip: 2,
            reversed: true,
        };
        let q = rev.apply(&p).unwrap();
        let c = clip(&q, 2);
        assert!(c.reversed && c.retimed());
        assert_eq!((c.start, c.offset, c.len), (50, 600, 300));
        assert_eq!(c.envelope[0].at, 849);
        // First frame plays what used to be the last, and so on.
        assert_eq!(c.frame(0).0, 399.0);
        assert_eq!(c.frame(299).0, 100.0);
        // Same envelope gain on the same audio.
        let before = clip(&p, 2);
        assert_eq!(
            before.envelope_at(before.source_at(50), 0.0),
            c.envelope_at(c.source_at(249), 0.0)
        );
        // Back again is where it started.
        let r = Command::ReverseClip {
            clip: 2,
            reversed: false,
        }
        .apply(&q)
        .unwrap();
        let c = clip(&r, 2);
        assert!(!c.reversed && c.audio.is_none());
        assert_eq!((c.offset, c.len, c.envelope[0].at), (100, 300, 150));
        // Asking for what it already is changes nothing.
        let again = rev.apply(&q).unwrap();
        assert_eq!(clip(&again, 2).offset, 600);
    }

    #[test]
    fn fade_curves_shape_the_fades_and_stay_put() {
        let fades = |curve_in, curve_out| Command::SetClipFades {
            clip: 2,
            fade_in: 100,
            fade_out: 100,
            curve_in,
            curve_out,
        };
        let p = fades(Some(FadeCurve::Exp), Some(FadeCurve::S))
            .apply(&project())
            .unwrap();
        let c = clip(&p, 2);
        assert_eq!(c.fade_at(50), 0.25);
        assert_eq!(c.fade_at(500), 1.0);
        // Halfway through, an S curve is at half level, and eases near the ends.
        assert_eq!(c.fade_at(949), 0.5);
        assert!(c.fade_at(998) < 0.01 * 0.5);
        // Lengths alone keep the curves.
        let q = fades(None, None).apply(&p).unwrap();
        let c = clip(&q, 2);
        assert_eq!(
            (c.fade_in_curve, c.fade_out_curve),
            (FadeCurve::Exp, FadeCurve::S)
        );
        let json = serde_json::to_string(&fades(Some(FadeCurve::S), None)).unwrap();
        assert!(json.contains(r#""curve_in":"s""#), "{json}");
    }

    #[test]
    fn master_gain_scales_the_mix() {
        let mut p = project();
        let src = Arc::new(Source::new(1, vec![0.5; 1000]).with_id(3));
        p.tracks[0].clips[0].source = src;
        let q = Command::SetMasterGain { gain_db: -6.0 }.apply(&p).unwrap();
        let loud = crate::render(Arc::new(p), 0, 10);
        let quiet = crate::render(Arc::new(q.clone()), 0, 10);
        let k = db_to_gain(-6.0);
        assert!(quiet
            .iter()
            .zip(&loud)
            .all(|(a, b)| (a - b * k).abs() < 1e-6));
        let top = Command::SetMasterGain { gain_db: 40.0 }.apply(&q).unwrap();
        assert_eq!(top.master_gain, db_to_gain(MAX_TRACK_DB));
        assert_eq!(
            Command::SetMasterGain { gain_db: 0.0 }.label(),
            "Master volume"
        );
    }

    #[test]
    fn tracks_move_and_take_colours() {
        let p = project();
        let q = Command::MoveTrack { track: 4, index: 0 }.apply(&p).unwrap();
        assert_eq!(q.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [4, 1]);
        let r = Command::MoveTrack {
            track: 4,
            index: 99,
        }
        .apply(&q)
        .unwrap();
        assert_eq!(r.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 4]);
        assert!(!r.same_edit(&q));
        let c = Command::SetTrackColor {
            track: 1,
            color: Some(3),
        }
        .apply(&p)
        .unwrap();
        assert_eq!(c.tracks[0].color, Some(3));
        assert!(Command::MoveTrack { track: 9, index: 0 }.apply(&p).is_err());
    }
}
