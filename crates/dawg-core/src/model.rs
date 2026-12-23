use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::automation::{
    default_steps, rise, AutoLane, AutoShape, WorkedOut, MAX_STEPS, MIN_STEPS,
};
use crate::device::Device;

/// The longest tail playback and export wait for after the last clip.
pub const MAX_TAIL_SECONDS: f64 = 30.0;
use crate::stretch;

/// Decoded audio, interleaved `f32`, at the project sample rate.
///
/// Sources are shared between clips and never change once decoded, so the
/// audio thread can read them without locks.
/// Cloning shares the samples.
#[derive(Debug, Clone)]
pub struct Source {
    id: u64,
    channels: u16,
    samples: Arc<[f32]>,
}

impl Source {
    /// `samples` is interleaved. Sources with more than two channels play
    /// their first two; export keeps every channel (see [`crate::wav`]).
    pub fn new(channels: u16, samples: impl Into<Arc<[f32]>>) -> Self {
        assert!(channels >= 1, "a source needs at least one channel");
        let samples = samples.into();
        assert!(
            samples.len() % channels as usize == 0,
            "sample count {} is not a multiple of {channels} channels",
            samples.len()
        );
        Self {
            id: 0,
            channels,
            samples,
        }
    }

    /// The same audio under the id a project knows it by.
    pub fn with_id(self, id: u64) -> Self {
        Self { id, ..self }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn frames(&self) -> u64 {
        (self.samples.len() / self.channels as usize) as u64
    }

    /// Interleaved samples.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// The same audio back to front, under the same id.
    pub fn reversed(&self) -> Source {
        let ch = self.channels as usize;
        let mut out = Vec::with_capacity(self.samples.len());
        for f in self.samples.chunks_exact(ch).rev() {
            out.extend_from_slice(f);
        }
        Source::new(self.channels, out).with_id(self.id)
    }

    /// Left and right sample at `frame`; mono is copied to both sides.
    #[inline]
    pub(crate) fn frame(&self, frame: u64) -> (f32, f32) {
        let i = frame as usize * self.channels as usize;
        if self.channels == 1 {
            let s = self.samples[i];
            (s, s)
        } else {
            (self.samples[i], self.samples[i + 1])
        }
    }
}

/// One point of a clip's volume envelope, and the segment that follows it,
/// which has an automation curve's shapes. The segment's fields are left out
/// of JSON when they are a straight line's.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EnvPoint {
    /// Source frame the point sits on, so trimming a clip never slides its
    /// envelope against the audio.
    pub at: u64,
    /// Linear gain, 0 to [`ENV_MAX`].
    pub gain: f32,
    /// As [`crate::AutoPoint`]'s: -1 to 1, 0 is straight.
    #[serde(default, skip_serializing_if = "is_straight")]
    pub tension: f64,
    #[serde(default, skip_serializing_if = "is_curve")]
    pub shape: AutoShape,
    /// Stairs in the segment, 2 to 32.
    #[serde(default = "default_steps", skip_serializing_if = "is_default_steps")]
    pub steps: u8,
    /// A hold or stairs turned around with its clip: each jump comes at the
    /// start of its step instead of at the end. Nothing on the other
    /// shapes, whose mirror image is a tension.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirrored: bool,
}

fn is_straight(tension: &f64) -> bool {
    *tension == 0.0
}

fn is_curve(shape: &AutoShape) -> bool {
    *shape == AutoShape::Curve
}

fn is_default_steps(steps: &u8) -> bool {
    *steps == default_steps()
}

impl EnvPoint {
    /// A point with a straight line after it.
    pub fn new(at: u64, gain: f32) -> EnvPoint {
        EnvPoint {
            at,
            gain,
            tension: 0.0,
            shape: AutoShape::Curve,
            steps: default_steps(),
            mirrored: false,
        }
    }

    /// The point with its segment's settings in range.
    pub(crate) fn tidy(self) -> EnvPoint {
        EnvPoint {
            tension: if self.tension.is_finite() {
                self.tension.clamp(-1.0, 1.0)
            } else {
                0.0
            },
            steps: self.steps.clamp(MIN_STEPS, MAX_STEPS),
            mirrored: self.mirrored && self.shape.jumps(),
            ..self
        }
    }

    /// This point at `at`, starting the mirror image of `seg`'s segment.
    fn facing(self, at: u64, seg: &EnvPoint) -> EnvPoint {
        EnvPoint {
            at,
            gain: self.gain,
            // An S is its own mirror image.
            tension: if seg.shape == AutoShape::Curve {
                -seg.tension
            } else {
                seg.tension
            },
            shape: seg.shape,
            steps: seg.steps,
            mirrored: seg.shape.jumps() && !seg.mirrored,
        }
    }

    /// The gain at source frame `at`, from this point to the next, `b`.
    /// `slope` is how long a jump takes, in source frames.
    #[inline]
    fn toward(&self, b: &EnvPoint, at: u64, slope: f64) -> f64 {
        let len = (b.at - self.at) as f64;
        let into = (at - self.at) as f64;
        let y = if self.mirrored {
            1.0 - rise(self.shape, self.tension, self.steps, len - into, len, slope)
        } else {
            rise(self.shape, self.tension, self.steps, into, len, slope)
        };
        self.gain as f64 + (b.gain as f64 - self.gain as f64) * y
    }
}

/// Tempo of a new project.
pub const DEFAULT_BPM: f64 = 120.0;
/// Slowest and fastest tempo.
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 999.0;

/// Top of the envelope range: about +1.9 dB, so 0 dB sits at 80% height.
pub const ENV_MAX: f32 = 1.25;

/// Shape of a fade, from silence to full level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    /// A straight line.
    #[default]
    Linear,
    /// Slow near silence, quick near full level: `t²`.
    Exp,
    /// Eases in and out: smoothstep.
    S,
}

impl FadeCurve {
    /// Level at `t` (0 is silence, 1 full) along the fade.
    #[inline]
    pub fn shape(self, t: f64) -> f64 {
        match self {
            FadeCurve::Linear => t,
            FadeCurve::Exp => t * t,
            FadeCurve::S => t * t * (3.0 - 2.0 * t),
        }
    }
}

/// A window onto a source, placed on a track's timeline.
#[derive(Debug, Clone)]
pub struct Clip {
    /// Stable id, unique in the project.
    pub id: u64,
    pub source: Arc<Source>,
    /// Timeline position of the clip's first frame.
    pub start: u64,
    /// First source frame that plays (the trimmed-off head).
    pub offset: u64,
    /// Number of timeline frames that play. With a stretch they cover
    /// `len / stretch` source frames.
    pub len: u64,
    /// Linear gain.
    pub gain: f32,
    /// Fade from silence over the first `fade_in` frames.
    pub fade_in: u64,
    /// Fade to silence over the last `fade_out` frames.
    pub fade_out: u64,
    pub fade_in_curve: FadeCurve,
    pub fade_out_curve: FadeCurve,
    /// Plays the source backwards. `offset` and envelope points are then
    /// frames of the reversed source, so trims and envelopes work as on any
    /// other clip; [`Clip::audio`] holds the reversed audio.
    pub reversed: bool,
    /// Volume envelope, sorted by `at`. Empty is flat at unity; between
    /// points the gain goes by the first one's shape, and it holds the first
    /// and last values outside them.
    pub envelope: Arc<[EnvPoint]>,
    /// Timeline frames per source frame: 2.0 plays the audio twice as long,
    /// at the same pitch.
    pub stretch: f64,
    /// Pitch shift in semitones, keeping the length.
    pub pitch: f32,
    /// The whole source stretched and pitched, when either is set; frame `j`
    /// is source position `j / stretch`. Made by [`Clip::retime`].
    pub audio: Option<Arc<Source>>,
}

impl Clip {
    /// The whole source at `start`, unity gain.
    pub fn new(source: Arc<Source>, start: u64) -> Self {
        let len = source.frames();
        Self {
            id: 0,
            source,
            start,
            offset: 0,
            len,
            gain: 1.0,
            fade_in: 0,
            fade_out: 0,
            fade_in_curve: FadeCurve::Linear,
            fade_out_curve: FadeCurve::Linear,
            reversed: false,
            envelope: Arc::new([]),
            stretch: 1.0,
            pitch: 0.0,
            audio: None,
        }
    }

    pub fn end(&self) -> u64 {
        self.start + self.len
    }

    /// Stretched, pitched or reversed: the clip plays [`Clip::audio`].
    pub fn retimed(&self) -> bool {
        self.stretch != 1.0 || self.pitch != 0.0 || self.reversed
    }

    /// Remakes [`Clip::audio`] for the current stretch and pitch, unless
    /// `like` (another clip of the same source) already has it.
    pub fn retime(&mut self, rate: u32, like: Option<&Clip>) {
        if !self.retimed() {
            self.audio = None;
            return;
        }
        if let Some(a) = like.filter(|c| {
            Arc::ptr_eq(&c.source, &self.source)
                && c.stretch == self.stretch
                && c.pitch == self.pitch
                && c.reversed == self.reversed
        }) {
            if let Some(audio) = &a.audio {
                self.audio = Some(audio.clone());
                return;
            }
        }
        let reversed;
        let src: &Source = if self.reversed {
            reversed = self.source.reversed();
            &reversed
        } else {
            &self.source
        };
        self.audio = Some(Arc::new(if self.stretch == 1.0 && self.pitch == 0.0 {
            src.clone()
        } else {
            stretch::process(src, rate, self.stretch, self.pitch)
        }));
    }

    /// Source frames the clip covers from `offset` on.
    pub fn covered(&self) -> u64 {
        let n = if self.stretch == 1.0 {
            self.len
        } else {
            (self.len as f64 / self.stretch).ceil() as u64
        };
        n.min(self.source.frames().saturating_sub(self.offset))
    }

    /// Turns the clip around: the same stretch of audio, played the other
    /// way, with its envelope mirrored onto it. Call [`Clip::retime`] after.
    pub fn reverse(&mut self) {
        let frames = self.source.frames();
        self.offset = frames.saturating_sub(self.offset + self.covered());
        let last = frames.saturating_sub(1);
        // A segment belongs to the point before it, which from the other end
        // is the one that was after it. The last point's leads nowhere, and
        // goes to the new last one, so turning back restores it.
        let env = &self.envelope;
        let n = env.len();
        let env: Vec<EnvPoint> = (0..n)
            .rev()
            .map(|i| env[i].facing(last - env[i].at.min(last), &env[(i + n - 1) % n]))
            .collect();
        self.envelope = env.into();
        self.reversed = !self.reversed;
    }

    /// Source position of frame `i` of the clip.
    #[inline]
    pub fn source_at(&self, i: u64) -> u64 {
        if self.stretch == 1.0 {
            self.offset + i
        } else {
            self.offset + (i as f64 / self.stretch) as u64
        }
    }

    /// Longest the clip can be from source frame `offset` on, in timeline
    /// frames.
    pub fn max_len(&self, offset: u64) -> u64 {
        let rest = self.source.frames().saturating_sub(offset);
        if self.stretch == 1.0 {
            rest
        } else {
            (rest as f64 * self.stretch).floor() as u64
        }
    }

    /// Left and right sample at frame `i` of the clip, before gain.
    #[inline]
    pub(crate) fn frame(&self, i: u64) -> (f32, f32) {
        match &self.audio {
            Some(a) => {
                let at = (self.offset as f64 * self.stretch).round() as u64 + i;
                a.frame(at.min(a.frames().saturating_sub(1)))
            }
            None => self.source.frame(self.offset + i),
        }
    }

    /// Fade multiplier at frame `i` of the clip (0 is the first frame that
    /// plays). Exactly 1.0 outside the fades, so untouched frames stay
    /// bit-identical on export.
    #[inline]
    pub fn fade_at(&self, i: u64) -> f64 {
        let mut f = 1.0;
        if i < self.fade_in {
            f *= self.fade_in_curve.shape(i as f64 / self.fade_in as f64);
        }
        let tail = self.len.saturating_sub(self.fade_out);
        if self.fade_out > 0 && i >= tail {
            f *= self
                .fade_out_curve
                .shape(self.len.saturating_sub(i + 1) as f64 / self.fade_out as f64);
        }
        f
    }

    /// Envelope gain at source frame `at`. `jump` is how long a hold's or a
    /// stair's jump takes as it plays, in timeline frames:
    /// [`crate::automation::jump_frames`]. Real-time safe.
    #[inline]
    pub fn envelope_at(&self, at: u64, jump: f64) -> f64 {
        let env = &self.envelope[..];
        let (first, last) = match (env.first(), env.last()) {
            (Some(f), Some(l)) => (f, l),
            _ => return 1.0,
        };
        if at <= first.at {
            return first.gain as f64;
        }
        if at >= last.at {
            return last.gain as f64;
        }
        // First point past `at`; there is one before it.
        let k = env.partition_point(|p| p.at <= at);
        env[k - 1].toward(&env[k], at, jump / self.stretch)
    }

    /// Total multiplier (clip gain, fades and envelope) at frame `i` of the
    /// clip; `jump` as for [`Clip::envelope_at`]. The renderer and the WAV
    /// export both use it.
    #[inline]
    pub fn gain_at(&self, i: u64, jump: f64) -> f64 {
        self.gain as f64 * self.fade_at(i) * self.envelope_at(self.source_at(i), jump)
    }

    /// True when the clip plays the source's frames unchanged.
    pub fn is_unity(&self) -> bool {
        self.gain == 1.0
            && self.fade_in == 0
            && self.fade_out == 0
            && self.envelope.iter().all(|p| p.gain == 1.0)
    }

    /// Plays the same audio, apart from its gain (which the renderer ramps):
    /// same source, position, trim, fades, envelope, direction and retime.
    pub fn same_sound(&self, other: &Clip) -> bool {
        self.id == other.id
            && Arc::ptr_eq(&self.source, &other.source)
            && self.start == other.start
            && self.offset == other.offset
            && self.len == other.len
            && self.fade_in == other.fade_in
            && self.fade_out == other.fade_out
            && self.fade_in_curve == other.fade_in_curve
            && self.fade_out_curve == other.fade_out_curve
            && self.reversed == other.reversed
            && (Arc::ptr_eq(&self.envelope, &other.envelope) || self.envelope == other.envelope)
            && self.stretch == other.stretch
            && self.pitch == other.pitch
            && match (&self.audio, &other.audio) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    /// Same edit state: source, position, trim, gain, fades and envelope.
    pub fn same_edit(&self, other: &Clip) -> bool {
        self.id == other.id
            && Arc::ptr_eq(&self.source, &other.source)
            && self.start == other.start
            && self.offset == other.offset
            && self.len == other.len
            && self.gain == other.gain
            && self.fade_in == other.fade_in
            && self.fade_out == other.fade_out
            && self.fade_in_curve == other.fade_in_curve
            && self.fade_out_curve == other.fade_out_curve
            && self.reversed == other.reversed
            && self.envelope == other.envelope
            && self.stretch == other.stretch
            && self.pitch == other.pitch
    }
}

/// The master's channel id in sends and sidechains. Tracks get ids from 1.
pub const MASTER: u64 = 0;

/// A channel's output into another channel (or the master), after the
/// sender's volume and pan.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Send {
    /// A channel id, or [`MASTER`].
    pub to: u64,
    /// Linear gain.
    pub gain: f32,
}

impl Send {
    /// Straight to the master at 0 dB: where a new channel goes.
    pub const fn master() -> Send {
        Send {
            to: MASTER,
            gain: 1.0,
        }
    }
}

/// Left and right gain of a volume (linear) and pan.
#[inline]
pub(crate) fn side_gains(gain: f32, pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    (gain * (1.0 - p).min(1.0), gain * (1.0 + p).min(1.0))
}

#[derive(Debug, Clone)]
pub struct Track {
    /// Stable id, unique in the project.
    pub id: u64,
    pub name: String,
    pub clips: Vec<Clip>,
    /// Linear gain.
    pub gain: f32,
    /// -1 (left) to 1 (right). A balance control: the centre leaves both
    /// sides untouched.
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    /// Devices in signal order. They run on the clips and incoming sends,
    /// before volume and pan.
    pub chain: Vec<Device>,
    /// Where the channel's output goes, after its volume and pan. Empty is
    /// silent ("No output").
    pub sends: Vec<Send>,
    /// Has a lane in the timeline. A mixer-only channel (a return or a bus
    /// made in the mixer) has none.
    pub lane: bool,
    /// Index into the UI's clip palette; `None` colours by position.
    pub color: Option<u8>,
    /// What the track holds: an id from [`crate::category::CATEGORIES`]
    /// (or a newer build's, kept as is).
    pub category: Option<String>,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            clips: Vec::new(),
            gain: 1.0,
            pan: 0.0,
            muted: false,
            solo: false,
            chain: Vec::new(),
            sends: vec![Send::master()],
            lane: true,
            color: None,
            category: None,
        }
    }
}

impl Track {
    /// Left and right gain from the track's volume and pan.
    #[inline]
    pub fn side_gains(&self) -> (f32, f32) {
        side_gains(self.gain, self.pan)
    }

    fn same_edit(&self, b: &Track) -> bool {
        self.id == b.id
            && self.name == b.name
            && self.gain == b.gain
            && self.pan == b.pan
            && self.muted == b.muted
            && self.solo == b.solo
            && self.chain == b.chain
            && self.sends == b.sends
            && self.lane == b.lane
            && self.color == b.color
            && self.category == b.category
            && self.clips.len() == b.clips.len()
            && self.clips.iter().zip(&b.clips).all(|(x, y)| x.same_edit(y))
    }
}

#[derive(Debug, Clone)]
pub struct Project {
    pub sample_rate: u32,
    pub tracks: Vec<Track>,
    /// Audio the project's clips can use, by [`Source::id`].
    pub sources: Vec<Arc<Source>>,
    /// The next id to hand out to a track, clip, lane, device or source.
    pub next_id: u64,
    /// Master volume, linear, on the sum of every track.
    pub master_gain: f32,
    /// The master's devices, before its volume.
    pub master_chain: Vec<Device>,
    /// Tempo for the bars-and-beats grid. Playback doesn't depend on it.
    pub bpm: f64,
    /// Rows of automation in the timeline: not tracks, and not channels.
    /// Within one place (under a track, or at the bottom) in order from the
    /// top.
    pub automation_lanes: Vec<AutoLane>,
    pub(crate) worked_out: WorkedOut,
}

impl Project {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            tracks: Vec::new(),
            sources: Vec::new(),
            next_id: 1,
            master_gain: 1.0,
            master_chain: Vec::new(),
            bpm: DEFAULT_BPM,
            automation_lanes: Vec::new(),
            worked_out: WorkedOut::default(),
        }
    }

    /// A project of `tracks` as they are, ids and all.
    pub fn with_tracks(sample_rate: u32, tracks: Vec<Track>) -> Self {
        Self {
            tracks,
            ..Self::new(sample_rate)
        }
    }

    /// Hands out a fresh id.
    pub fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn source(&self, id: u64) -> Option<&Arc<Source>> {
        self.sources.iter().find(|s| s.id() == id)
    }

    pub fn track(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    /// The clip with `id` and the index of its track.
    pub fn clip(&self, id: u64) -> Option<(usize, &Clip)> {
        self.tracks
            .iter()
            .enumerate()
            .find_map(|(t, track)| track.clips.iter().find(|c| c.id == id).map(|c| (t, c)))
    }

    /// Every clip, with its track.
    pub fn clips(&self) -> impl Iterator<Item = (&Track, &Clip)> {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(move |c| (t, c)))
    }

    /// Whether a track is heard: not muted, and soloed if anything is. A
    /// channel feeding a soloed one, or fed by one, counts as soloed, so
    /// soloing a bus plays what goes into it and soloing a track plays it
    /// through its buses.
    pub fn audible(&self, track: &Track) -> bool {
        if track.muted {
            return false;
        }
        if !self.tracks.iter().any(|t| t.solo) {
            return true;
        }
        track.solo
            || self
                .tracks
                .iter()
                .filter(|t| t.solo)
                .any(|s| self.feeds(s.id, track.id) || self.feeds(track.id, s.id))
    }

    /// Channel index by id; [`MASTER`] has none.
    pub fn channel(&self, id: u64) -> Option<usize> {
        if id == MASTER {
            return None;
        }
        self.tracks.iter().position(|t| t.id == id)
    }

    /// The channels whose signal channel `id` takes: senders, and the
    /// sources of its devices' sidechains.
    fn inputs(&self, id: u64) -> Vec<u64> {
        let mut v: Vec<u64> = self
            .tracks
            .iter()
            .filter(|t| t.sends.iter().any(|s| s.to == id))
            .map(|t| t.id)
            .collect();
        let chain = if id == MASTER {
            Some(&self.master_chain)
        } else {
            self.track(id).map(|t| &t.chain)
        };
        if let Some(chain) = chain {
            v.extend(chain.iter().filter_map(|d| d.sidechain));
        }
        v
    }

    /// Whether `from`'s signal reaches `to` through sends and sidechains.
    pub fn feeds(&self, from: u64, to: u64) -> bool {
        let mut seen = vec![to];
        let mut stack = vec![to];
        while let Some(at) = stack.pop() {
            for i in self.inputs(at) {
                if i == from {
                    return true;
                }
                if !seen.contains(&i) {
                    seen.push(i);
                    stack.push(i);
                }
            }
        }
        false
    }

    /// Whether a connection from `from` into `to` (a send, or a sidechain
    /// on one of `to`'s devices) would make a loop.
    pub fn would_loop(&self, from: u64, to: u64) -> bool {
        from == to || from == MASTER || self.feeds(to, from)
    }

    /// The project with a running effect of its own on every device, so
    /// rendering it leaves the original's (the ones playback is using)
    /// alone. Every offline render starts from this.
    pub fn detached(&self) -> Project {
        let mut p = self.clone();
        for t in &mut p.tracks {
            for d in &mut t.chain {
                *d = d.copy(d.id);
            }
        }
        for d in &mut p.master_chain {
            *d = d.copy(d.id);
        }
        p
    }

    /// Frames the mix rings on after the last clip: the longest channel's
    /// reverb and delay tails, and the master's. At most
    /// [`MAX_TAIL_SECONDS`]. With automation, the longest tail its curves
    /// can reach.
    pub fn tail_frames(&self) -> u64 {
        if let Some(a) = self.automation() {
            return a.tail();
        }
        let tail = |chain: &[Device]| chain.iter().map(|d| d.tail(self.bpm)).sum::<f64>();
        let channels = self
            .tracks
            .iter()
            .filter(|t| !t.muted)
            .map(|t| tail(&t.chain))
            .fold(0.0, f64::max);
        let seconds = (channels + tail(&self.master_chain)).min(MAX_TAIL_SECONDS);
        (seconds * self.sample_rate as f64).ceil() as u64
    }

    /// Every device and the channel it's on ([`MASTER`] for the master).
    pub fn devices(&self) -> impl Iterator<Item = (u64, &Device)> {
        self.master_chain.iter().map(|d| (MASTER, d)).chain(
            self.tracks
                .iter()
                .flat_map(|t| t.chain.iter().map(move |d| (t.id, d))),
        )
    }

    /// A channel's chain by channel id; [`MASTER`] is the master's.
    pub fn chain_mut(&mut self, id: u64) -> Option<&mut Vec<Device>> {
        if id == MASTER {
            Some(&mut self.master_chain)
        } else {
            self.tracks
                .iter_mut()
                .find(|t| t.id == id)
                .map(|t| &mut t.chain)
        }
    }

    /// Same edit state as `other`, clip by clip.
    pub fn same_edit(&self, other: &Project) -> bool {
        self.sample_rate == other.sample_rate
            && self.master_gain == other.master_gain
            && self.master_chain == other.master_chain
            && self.bpm == other.bpm
            && self.automation_lanes == other.automation_lanes
            && self.tracks.len() == other.tracks.len()
            && self
                .tracks
                .iter()
                .zip(&other.tracks)
                .all(|(a, b)| a.same_edit(b))
    }

    /// Timeline frames from the first clip heard to the end of the last, or
    /// of the last automation clip past it: what a mixdown covers. `None`
    /// when nothing is heard.
    pub fn audible_span(&self) -> Option<(u64, u64)> {
        let heard = self.clips().filter(|(t, _)| self.audible(t));
        let (mut lo, mut hi) = (u64::MAX, 0);
        for (_, c) in heard {
            lo = lo.min(c.start);
            hi = hi.max(c.end());
        }
        if hi <= lo {
            return None;
        }
        let auto = self.automation_clips().filter(|(l, _)| l.on);
        Some((lo, auto.fold(hi, |hi, (_, c)| hi.max(c.end()))))
    }

    /// Timeline frame of the first clip, or 0 when there are none.
    pub fn start(&self) -> u64 {
        self.clips().map(|(_, c)| c.start).min().unwrap_or(0)
    }

    /// Timeline frame just past the last clip, automation included.
    pub fn end(&self) -> u64 {
        let auto = self.automation_clips().map(|(_, c)| c.end());
        self.clips()
            .map(|(_, c)| c.end())
            .chain(auto)
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shaped(at: u64, gain: f32, shape: AutoShape, tension: f64, steps: u8) -> EnvPoint {
        EnvPoint {
            shape,
            tension,
            steps,
            ..EnvPoint::new(at, gain)
        }
    }

    fn with_envelope(env: Vec<EnvPoint>) -> Clip {
        Clip {
            envelope: env.into(),
            ..Clip::new(Arc::new(Source::new(1, vec![1.0; 20_000])), 0)
        }
    }

    fn every_shape() -> Clip {
        with_envelope(vec![
            shaped(100, 0.1, AutoShape::Curve, 0.6, 4),
            shaped(3_000, 1.0, AutoShape::Curve, 0.0, 4),
            shaped(5_000, 0.3, AutoShape::S, 0.8, 4),
            shaped(9_000, 1.2, AutoShape::Hold, 0.0, 4),
            shaped(13_000, 0.2, AutoShape::Stairs, 0.0, 5),
            shaped(18_000, 0.9, AutoShape::Curve, 0.4, 4),
        ])
    }

    #[test]
    fn a_plain_envelope_is_the_straight_line_it_always_was() {
        let c = with_envelope(vec![
            EnvPoint::new(7, 0.3),
            EnvPoint::new(1_000, 1.1),
            EnvPoint::new(1_003, 0.0),
        ]);
        for at in 0..1_100u64 {
            let line = |a: &EnvPoint, b: &EnvPoint| {
                let t = (at - a.at) as f64 / (b.at - a.at) as f64;
                a.gain as f64 + (b.gain as f64 - a.gain as f64) * t
            };
            let e = &c.envelope;
            let want = match at {
                0..=7 => 0.3f32 as f64,
                8..=999 => line(&e[0], &e[1]),
                1_000..=1_002 => line(&e[1], &e[2]),
                _ => 0.0,
            };
            assert_eq!(c.envelope_at(at, 960.0).to_bits(), want.to_bits(), "{at}");
        }
        assert_eq!(with_envelope(Vec::new()).envelope_at(5, 960.0), 1.0);
    }

    #[test]
    fn an_envelope_goes_as_an_automation_curve_does() {
        use crate::automation::{curve_at, AutoPoint};
        let c = every_shape();
        let points: Vec<AutoPoint> = c
            .envelope
            .iter()
            .map(|p| AutoPoint {
                tension: p.tension,
                shape: p.shape,
                steps: p.steps,
                ..AutoPoint::new(p.at, p.gain as f64)
            })
            .collect();
        for at in 0..20_000 {
            let want = curve_at(&points, at as f64, 960.0);
            assert_eq!(c.envelope_at(at, 960.0), want, "{at}");
        }
    }

    #[test]
    fn envelope_jumps_are_short_slopes_however_the_clip_is_stretched() {
        for stretch in [0.5, 1.0, 4.0] {
            let mut c = every_shape();
            c.stretch = stretch;
            // From the hold on.
            let first = (9_000.0 * stretch) as u64;
            let mut last = c.envelope_at(c.source_at(first), 960.0);
            for i in first + 1..c.max_len(0) {
                let g = c.envelope_at(c.source_at(i), 960.0);
                // The steepest is the hold's 1.0 over 960 frames of the
                // timeline; a stretched source frame lasts `stretch` of them.
                let most = 1.01 / 960.0 * stretch.max(1.0);
                assert!((g - last).abs() <= most, "x{stretch} at {i}: {last} to {g}");
                last = g;
            }
        }
    }

    #[test]
    fn reversing_mirrors_every_shape_and_back_again() {
        let c = every_shape();
        let mut r = c.clone();
        r.reverse();
        assert_eq!(r.envelope[0].shape, AutoShape::Stairs);
        assert!(r.envelope[0].mirrored && r.envelope[1].mirrored);
        assert_eq!(
            (r.envelope[4].shape, r.envelope[4].tension),
            (AutoShape::Curve, -0.6)
        );
        for at in 0..20_000 {
            let (a, b) = (c.envelope_at(at, 960.0), r.envelope_at(19_999 - at, 960.0));
            assert!((a - b).abs() < 1e-9, "{at}: {a}, reversed {b}");
        }
        r.reverse();
        assert_eq!(r.envelope, c.envelope);
        assert!(r.same_edit(&c));
    }

    /// An envelope with every shape and the same one reversed, for the UI's
    /// copy of [`Clip::envelope_at`]. `DAWG_BLESS=1` writes it anew.
    #[test]
    fn the_envelope_matches_the_shared_vectors() {
        let mut clips = [every_shape(), every_shape(), every_shape()];
        clips[1].reverse();
        clips[2].stretch = 2.5;
        let now: Vec<_> = clips
            .iter()
            .map(|c| {
                let at = |i: u64| (i * 127, c.envelope_at(i * 127, 960.0));
                serde_json::json!({
                    "stretch": c.stretch,
                    "envelope": &c.envelope[..],
                    "samples": (0..157).map(at).collect::<Vec<_>>(),
                })
            })
            .collect();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/envelope_vectors.json");
        if std::env::var_os("DAWG_BLESS").is_some() {
            let file = serde_json::json!({
                "about": "Clip volume envelopes (Clip::envelope_at): the gain at source frames, for the UI's tests. jump is 20 ms at 48 kHz, in timeline frames.",
                "jump": 960,
                "clips": now,
            });
            std::fs::write(path, file.to_string() + "\n").unwrap();
        }
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for (a, b) in saved["clips"].as_array().unwrap().iter().zip(&now) {
            assert_eq!(a["envelope"], b["envelope"]);
            let samples = |v: &serde_json::Value| -> Vec<(u64, f64)> {
                serde_json::from_value(v["samples"].clone()).unwrap()
            };
            for (was, is) in samples(a).into_iter().zip(samples(b)) {
                assert!((was.1 - is.1).abs() < 1e-9, "{is:?}, not {was:?}");
            }
        }
    }

    #[test]
    fn a_plain_envelope_point_is_saved_as_before() {
        let json = |p: &EnvPoint| serde_json::to_string(p).unwrap();
        assert_eq!(json(&EnvPoint::new(5, 0.5)), r#"{"at":5,"gain":0.5}"#);
        let old: EnvPoint = serde_json::from_str(r#"{"at":5,"gain":0.5}"#).unwrap();
        assert_eq!(old, EnvPoint::new(5, 0.5));
        let new = EnvPoint {
            mirrored: true,
            ..shaped(5, 0.5, AutoShape::Stairs, 0.0, 7)
        };
        assert_eq!(serde_json::from_str::<EnvPoint>(&json(&new)).unwrap(), new);
    }
}
