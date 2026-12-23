//! The playback side of the audio callback, without the device.
//!
//! The app's output stream calls [`Player::fill`]; everything else talks to
//! it through a [`PlayerHandle`] over lock-free rings. Snapshots the player
//! lets go of travel back on a second ring and are freed by the handle's
//! thread, never the audio thread.
//!
//! The project plays at its own rate. When the device runs at another one,
//! a 4-point Hermite interpolator converts on the fly. That is for listening
//! only: export never resamples.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use realfft::RealFftPlanner;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::automation::Target;
pub use crate::follow::MAX_OVERRIDES;
use crate::model::Project;
use crate::render::{Renderer, DEVICE_STATES, METER_TRACKS, NO_TAP, OUT_CHANNELS};

/// Frames rendered per block.
const BLOCK: usize = 256;
/// Messages in flight; also bounds the snapshots awaiting release.
const RING: usize = 64;
/// Shortest loop the player keeps, in frames: anything shorter is stretched
/// to this. A loop of a few frames is an audible buzz, not music.
pub const MIN_LOOP: u64 = 1024;
/// Length of the fade-out before, and the fade-in after, a jump during
/// playback, in seconds: long enough not to click, too short to hear.
const SEEK_FADE_SECONDS: f64 = 0.004;

pub enum PlayerMsg {
    Project(Arc<Project>),
    /// Play timeline frames `from..to`, then stop, or with `looping` jump
    /// back to `loop_from` and carry on until stopped.
    Play {
        from: u64,
        to: u64,
        looping: Option<u64>,
    },
    /// Change where playback stops or loops back without seeking, so a loop
    /// being dragged doesn't restart the sound on every move. Jumps to
    /// `looping` only if the playhead is outside the new loop. Ignored when
    /// stopped.
    Bounds {
        to: u64,
        looping: Option<u64>,
    },
    Stop,
    /// An automated control turned by hand: it plays at `travel` (0 to 1)
    /// in place of its curve.
    Override {
        target: Target,
        travel: f64,
    },
    /// Back to the curve, for one control or all of them.
    Release(Option<Target>),
}

pub struct PlayerShared {
    playing: AtomicBool,
    position: AtomicU64,
    /// Peak level per track and side since the last read, as `f32` bits.
    /// Non-negative floats order like their bits, so `fetch_max` works.
    peaks: [[AtomicU32; 2]; METER_TRACKS],
    /// The same for the master output, after the master volume.
    master: [AtomicU32; 2],
    /// The device the analyser listens to, or [`NO_TAP`].
    tap_device: AtomicU64,
    /// Per device state: its device's id and the most gain reduction
    /// (dB, as `f32` bits) since the last read.
    reduction: [(AtomicU64, AtomicU32); DEVICE_STATES],
}

impl Default for PlayerShared {
    fn default() -> Self {
        Self {
            playing: AtomicBool::new(false),
            position: AtomicU64::new(0),
            tap_device: AtomicU64::new(NO_TAP),
            reduction: std::array::from_fn(|_| (AtomicU64::new(NO_TAP), AtomicU32::new(0))),
            peaks: std::array::from_fn(|_| [AtomicU32::new(0), AtomicU32::new(0)]),
            master: [AtomicU32::new(0), AtomicU32::new(0)],
        }
    }
}

/// The control side. Not real-time; lives with the app state.
pub struct PlayerHandle {
    tx: Producer<PlayerMsg>,
    garbage: Consumer<Arc<Project>>,
    shared: Arc<PlayerShared>,
    analyser: Analyser,
}

/// FFT size of the analyser: about 6 Hz per bin at 48 kHz.
const ANALYSER_FFT: usize = 8192;
/// Points of a spectrum, log-spaced.
pub const SPECTRUM_POINTS: usize = 256;
/// Lowest frequency of a spectrum.
pub const SPECTRUM_FROM_HZ: f64 = 10.0;

/// The handle's side of the analyser: the tapped track's latest samples.
struct Analyser {
    rx: Consumer<f32>,
    /// The last `ANALYSER_FFT` samples, oldest first.
    hist: Vec<f32>,
    /// Samples taken since the last spectrum.
    fresh: usize,
    window: Vec<f64>,
}

/// One track's spectrum after its EQ: `db[i]` is the level at
/// `from_hz × (to_hz / from_hz)^(i / (len − 1))`, in dBFS for a sine.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spectrum {
    pub from_hz: f64,
    pub to_hz: f64,
    pub db: Vec<f32>,
}

impl PlayerHandle {
    /// Sends `msg`. Returns false if the player stopped taking messages.
    pub fn send(&mut self, msg: PlayerMsg) -> bool {
        self.collect();
        if let PlayerMsg::Project(p) = &msg {
            // Here, not on the audio thread.
            p.prepare();
        }
        if let PlayerMsg::Play { from, .. } = msg {
            // Report the new position straight away, before the callback
            // picks it up.
            self.shared.position.store(from, Ordering::Relaxed);
            self.shared.playing.store(true, Ordering::Relaxed);
        }
        if let PlayerMsg::Stop = msg {
            self.shared.playing.store(false, Ordering::Relaxed);
        }
        self.tx.push(msg).is_ok()
    }

    /// Frees snapshots the player is done with.
    pub fn collect(&mut self) {
        while self.garbage.pop().is_ok() {}
    }

    pub fn playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// Timeline frame being heard (give or take the device buffer).
    pub fn position(&self) -> u64 {
        self.shared.position.load(Ordering::Relaxed)
    }

    /// Peak level (linear, left and right) of each of the first `tracks`
    /// tracks since the last call, which resets them.
    /// The spectrum after `device`, from what played since the last call,
    /// or `None` when nothing new played. Starts listening to that device;
    /// `None` stops listening.
    pub fn spectrum(&mut self, device: Option<u64>, rate: u32) -> Option<Spectrum> {
        let track = device;
        self.shared
            .tap_device
            .store(device.unwrap_or(NO_TAP), Ordering::Relaxed);
        let a = &mut self.analyser;
        let mut n = 0;
        while let Ok(x) = a.rx.pop() {
            a.hist.push(x);
            n += 1;
        }
        if a.hist.len() > ANALYSER_FFT {
            a.hist.drain(..a.hist.len() - ANALYSER_FFT);
        }
        a.fresh += n;
        if track.is_none() || a.fresh == 0 {
            return None;
        }
        a.fresh = 0;
        let mut buf = vec![0f64; ANALYSER_FFT];
        let pad = ANALYSER_FFT - a.hist.len();
        for (i, &x) in a.hist.iter().enumerate() {
            buf[pad + i] = x as f64 * a.window[pad + i];
        }
        let fft = RealFftPlanner::<f64>::new().plan_fft_forward(ANALYSER_FFT);
        let mut spec = fft.make_output_vec();
        fft.process(&mut buf, &mut spec).ok()?;
        // A full-scale sine reads 0 dB.
        let scale = 2.0 / a.window.iter().sum::<f64>();
        let mags: Vec<f64> = spec.iter().map(|c| c.norm() * scale).collect();
        let bin_hz = rate as f64 / ANALYSER_FFT as f64;
        let to_hz = rate as f64 / 2.0;
        let ratio = to_hz / SPECTRUM_FROM_HZ;
        let mut db = Vec::with_capacity(SPECTRUM_POINTS);
        for i in 0..SPECTRUM_POINTS {
            let at = |k: f64| SPECTRUM_FROM_HZ * ratio.powf(k / (SPECTRUM_POINTS - 1) as f64);
            let (lo, hi) = (at(i as f64 - 0.5) / bin_hz, at(i as f64 + 0.5) / bin_hz);
            // Where a point spans several bins, the loudest; where it falls
            // between two, a blend of them.
            let m = if hi - lo >= 1.0 {
                let (a, b) = (
                    lo.ceil() as usize,
                    (hi.floor() as usize).min(mags.len() - 1),
                );
                mags[a.min(b)..=b].iter().copied().fold(0.0, f64::max)
            } else {
                let x = (at(i as f64) / bin_hz).min((mags.len() - 2) as f64);
                let k = x.floor() as usize;
                mags[k] + (mags[k + 1] - mags[k]) * (x - k as f64)
            };
            db.push((20.0 * m.max(1e-9).log10()) as f32);
        }
        Some(Spectrum {
            from_hz: SPECTRUM_FROM_HZ,
            to_hz,
            db,
        })
    }

    /// The master output's peak level (left, right) since the last call.
    pub fn take_master_peak(&self) -> [f32; 2] {
        self.shared
            .master
            .each_ref()
            .map(|a| f32::from_bits(a.swap(0, Ordering::Relaxed)))
    }

    /// Each compressor's most gain reduction (dB, 0 or above) since the
    /// last call, by device id.
    pub fn take_reduction(&self) -> Vec<(u64, f32)> {
        self.shared
            .reduction
            .iter()
            .filter_map(|(id, gr)| {
                let id = id.load(Ordering::Relaxed);
                let gr = f32::from_bits(gr.swap(0, Ordering::Relaxed));
                (id != NO_TAP).then_some((id, gr))
            })
            .collect()
    }

    pub fn take_peaks(&self, tracks: usize) -> Vec<[f32; 2]> {
        self.shared.peaks[..tracks.min(METER_TRACKS)]
            .iter()
            .map(|p| {
                p.each_ref()
                    .map(|a| f32::from_bits(a.swap(0, Ordering::Relaxed)))
            })
            .collect()
    }
}

/// `to` and the loop start as the player uses them: a loop start at or past
/// `to` is no loop, and a loop is at least [`MIN_LOOP`] long.
fn loop_bounds(to: u64, looping: Option<u64>) -> (u64, Option<u64>) {
    match looping {
        Some(l) if l < to => (to.max(l + MIN_LOOP), Some(l)),
        _ => (to, None),
    }
}

/// The audio-thread side.
pub struct Player {
    rx: Consumer<PlayerMsg>,
    garbage: Producer<Arc<Project>>,
    shared: Arc<PlayerShared>,
    renderer: Renderer,
    channels: usize,
    device_rate: f64,
    playing: bool,
    stop_at: u64,
    /// Where playback jumps back to at `stop_at`; `None` stops there.
    loop_from: Option<u64>,
    block: Box<[f32]>,
    block_pos: usize,
    block_len: usize,
    /// Source frames `x[-1]`, `x[0]`, `x[1]`, `x[2]` around the read point.
    hist: [[f32; 2]; 4],
    frac: f64,
    /// Timeline frame of `hist[1]`, the one being heard.
    heard: u64,
    /// Source frames per device frame. At 1.0 the interpolator reads `x[0]`
    /// exactly, so same-rate playback is the render, bit for bit.
    step: f64,
    /// Output gain, 1 except around a jump during playback.
    gain: f32,
    /// Gain change per device frame while fading.
    fade_step: f32,
    /// A jump waiting for the fade-out: `from`, `to`, loop start.
    pending: Option<(u64, u64, Option<u64>)>,
    /// Source frames of device tails still to play after stopping: reverb
    /// and delay ring on, with no clips, until playback starts again.
    ring: u64,
}

/// A player for a device running at `device_rate` with `channels`
/// interleaved channels.
pub fn player(project: Arc<Project>, device_rate: u32, channels: usize) -> (Player, PlayerHandle) {
    let (tx, rx) = RingBuffer::new(RING);
    // Room for one released snapshot per message, and then some.
    let (gtx, grx) = RingBuffer::new(RING * 2);
    let shared = Arc::new(PlayerShared::default());
    let step = project.sample_rate as f64 / device_rate as f64;
    let (tap_tx, tap_rx) = RingBuffer::new(ANALYSER_FFT * 4);
    let mut renderer = Renderer::new(project, 0);
    renderer.set_tap(tap_tx);
    let player = Player {
        rx,
        garbage: gtx,
        shared: shared.clone(),
        renderer,
        channels: channels.max(1),
        device_rate: device_rate as f64,
        playing: false,
        stop_at: 0,
        loop_from: None,
        block: vec![0.0; BLOCK * OUT_CHANNELS].into_boxed_slice(),
        block_pos: 0,
        block_len: 0,
        hist: [[0.0; 2]; 4],
        frac: 0.0,
        heard: 0,
        step,
        gain: 1.0,
        fade_step: (1.0 / (SEEK_FADE_SECONDS * device_rate as f64).max(1.0)) as f32,
        pending: None,
        ring: 0,
    };
    let handle = PlayerHandle {
        tx,
        garbage: grx,
        shared,
        analyser: Analyser {
            rx: tap_rx,
            hist: Vec::with_capacity(ANALYSER_FFT * 2),
            fresh: 0,
            window: (0..ANALYSER_FFT)
                .map(|i| {
                    0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / ANALYSER_FFT as f64).cos()
                })
                .collect(),
        },
    };
    (player, handle)
}

impl Player {
    /// Fills one device buffer (interleaved, `channels` wide). Real-time
    /// safe: no allocation, locking or freeing.
    pub fn fill(&mut self, out: &mut [f32]) {
        self.handle_messages();
        let ch = self.channels;
        if !self.playing && self.ring == 0 {
            out.fill(0.0);
            return;
        }
        for frame in out.chunks_exact_mut(ch) {
            if self.playing && self.heard >= self.stop_at {
                self.halt();
                // Ran out before the fade did: nothing to fade, just go.
                if let Some((from, to, looping)) = self.pending.take() {
                    self.start(from, to, looping);
                    self.gain = 0.0;
                }
            }
            let [mut l, mut r] = if self.playing || self.ring > 0 {
                self.interpolated()
            } else {
                [0.0; 2]
            };
            if self.gain < 1.0 || self.pending.is_some() {
                l *= self.gain;
                r *= self.gain;
                self.fade();
            }
            match ch {
                1 => frame[0] = 0.5 * (l + r),
                _ => {
                    frame[0] = l;
                    frame[1] = r;
                    frame[2..].fill(0.0);
                }
            }
        }
        if !self.playing {
            self.shared.playing.store(false, Ordering::Relaxed);
        }
        self.shared.position.store(self.heard, Ordering::Relaxed);
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.pop() {
            match msg {
                PlayerMsg::Project(p) => {
                    self.step = p.sample_rate as f64 / self.device_rate;
                    if self.playing || self.ring > 0 {
                        // Crossfades to it where it sounds different; the
                        // old one comes back once that's done.
                        if let Some(old) = self.renderer.swap_project(p) {
                            self.free(old);
                        }
                    } else {
                        self.renderer.cut_to(p);
                    }
                    while let Some(p) = self.renderer.released() {
                        self.free(p);
                    }
                }
                PlayerMsg::Play { from, to, looping } => {
                    let (to, looping) = loop_bounds(to, looping);
                    self.jump(from, to, looping);
                }
                PlayerMsg::Bounds { to, looping } => {
                    if !self.playing {
                        continue;
                    }
                    let (to, looping) = loop_bounds(to, looping);
                    // Where playback is, or is about to jump to.
                    let at = self.pending.map_or(self.heard, |p| p.0);
                    match looping {
                        Some(l) if at < l || at >= to => self.jump(l, to, looping),
                        _ => match &mut self.pending {
                            // A jump is on its way: it takes the new bounds.
                            Some(p) => {
                                p.1 = to;
                                p.2 = looping;
                            }
                            None => {
                                self.stop_at = to;
                                self.loop_from = looping;
                            }
                        },
                    }
                }
                PlayerMsg::Override { target, travel } => {
                    self.renderer.hold_override(target, travel);
                }
                PlayerMsg::Release(target) => self.renderer.release_override(target),
                PlayerMsg::Stop => {
                    if self.playing {
                        self.halt();
                        self.renderer.freeze();
                        // What was rendered ahead is clips that won't be
                        // heard now.
                        self.block_pos = 0;
                        self.block_len = 0;
                    }
                    self.pending = None;
                    self.gain = 1.0;
                }
            }
        }
    }

    /// Hands a snapshot back to the handle's thread to free.
    fn free(&mut self, p: Arc<Project>) {
        if let Err(rtrb::PushError::Full(p)) = self.garbage.push(p) {
            // Never free on this thread; a leak is the lesser evil and
            // can't happen while the handle keeps collecting.
            std::mem::forget(p);
        }
    }

    /// Plays from `from`. From silence that's immediate and at full level,
    /// so playback starts bit for bit as the render; while sound is playing
    /// it fades out first and back in after, so the jump doesn't click.
    fn jump(&mut self, from: u64, to: u64, looping: Option<u64>) {
        if self.playing {
            self.pending = Some((from, to, looping));
        } else {
            self.gain = 1.0;
            self.start(from, to, looping);
        }
    }

    /// One device frame of fading: down to the pending jump, then back up.
    fn fade(&mut self) {
        if let Some((from, to, looping)) = self.pending {
            self.gain -= self.fade_step;
            if self.gain <= 0.0 {
                self.gain = 0.0;
                self.pending = None;
                self.start(from, to, looping);
            }
        } else {
            self.gain = (self.gain + self.fade_step).min(1.0);
        }
    }

    /// Stops the transport. The devices ring on with no clips for as long
    /// as their tails last; the next start clears them.
    fn halt(&mut self) {
        self.playing = false;
        self.ring = self.renderer.tail_frames();
    }

    fn start(&mut self, from: u64, to: u64, looping: Option<u64>) {
        // From silence: the first block is at the project's values, not
        // ramping from whatever played last.
        self.renderer.settle();
        self.renderer.seek(from);
        self.block_pos = 0;
        self.block_len = 0;
        self.stop_at = to;
        self.loop_from = looping;
        self.playing = true;
        self.ring = 0;
        self.heard = from;
        self.frac = 0.0;
        let a = self.next_src();
        let b = self.next_src();
        let c = self.next_src();
        self.hist = [[0.0; 2], a, b, c];
    }

    /// Timeline frame of the next source frame to be read.
    fn src_pos(&self) -> u64 {
        self.renderer.position() - (self.block_len - self.block_pos) as u64
    }

    /// The next rendered frame. At the stop point a loop goes round with
    /// the devices running on; with no loop, and once stopped, it's only
    /// what the devices still ring with.
    fn next_src(&mut self) -> [f32; 2] {
        let mut ringing = !self.playing;
        if !ringing && self.src_pos() >= self.stop_at {
            match self.loop_from {
                Some(back) => {
                    self.renderer.jump(back);
                    self.block_pos = 0;
                    self.block_len = 0;
                }
                None => ringing = true,
            }
        }
        if self.block_pos == self.block_len {
            self.renderer
                .tap_device(self.shared.tap_device.load(Ordering::Relaxed));
            self.renderer.ring_out(ringing);
            // Never past the stop point: what's after it must not reach
            // the devices, which keep what they're fed over a loop.
            let frames = if ringing {
                BLOCK
            } else {
                (self.stop_at - self.renderer.position()).clamp(1, BLOCK as u64) as usize
            };
            self.renderer
                .process(&mut self.block[..frames * OUT_CHANNELS]);
            while let Some(p) = self.renderer.released() {
                self.free(p);
            }
            for (shared, peak) in self.shared.peaks.iter().zip(self.renderer.take_peaks()) {
                shared[0].fetch_max(peak[0].to_bits(), Ordering::Relaxed);
                shared[1].fetch_max(peak[1].to_bits(), Ordering::Relaxed);
            }
            let reduction = &self.shared.reduction;
            self.renderer.take_reduction(|i, id, gr| {
                let (sid, sgr) = &reduction[i];
                if sid.swap(id, Ordering::Relaxed) != id {
                    sgr.store(0, Ordering::Relaxed);
                }
                sgr.fetch_max(gr.max(0.0).to_bits(), Ordering::Relaxed);
            });
            let (mut ml, mut mr) = (0.0f32, 0.0f32);
            for f in self.block[..frames * OUT_CHANNELS]
                .as_chunks::<OUT_CHANNELS>()
                .0
            {
                ml = ml.max(f[0].abs());
                mr = mr.max(f[1].abs());
            }
            self.shared.master[0].fetch_max(ml.to_bits(), Ordering::Relaxed);
            self.shared.master[1].fetch_max(mr.to_bits(), Ordering::Relaxed);
            self.block_pos = 0;
            self.block_len = frames;
        }
        let i = self.block_pos * OUT_CHANNELS;
        self.block_pos += 1;
        [self.block[i], self.block[i + 1]]
    }

    fn interpolated(&mut self) -> [f32; 2] {
        let t = self.frac as f32;
        let h = &self.hist;
        let mut y = [0.0; 2];
        for (c, y) in y.iter_mut().enumerate() {
            let (xm, x0, x1, x2) = (h[0][c], h[1][c], h[2][c], h[3][c]);
            let c1 = 0.5 * (x1 - xm);
            let c2 = xm - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
            let c3 = 0.5 * (x2 - xm) + 1.5 * (x0 - x1);
            *y = ((c3 * t + c2) * t + c1) * t + x0;
        }
        self.frac += self.step;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            let next = self.next_src();
            self.hist = [self.hist[1], self.hist[2], self.hist[3], next];
            if !self.playing {
                self.ring = self.ring.saturating_sub(1);
                continue;
            }
            self.heard += 1;
            if let Some(back) = self.loop_from {
                if self.heard >= self.stop_at {
                    self.heard = back + (self.heard - self.stop_at);
                }
            }
        }
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Clip, Source, Track};

    fn project(rate: u32, frames: usize) -> Arc<Project> {
        let samples: Vec<f32> = (0..frames).map(|i| (i % 50) as f32 / 100.0).collect();
        Arc::new(Project::with_tracks(
            rate,
            vec![Track {
                clips: vec![Clip::new(Arc::new(Source::new(1, samples)), 0)],
                ..Track::default()
            }],
        ))
    }

    /// An override is played until it is released, and one on a control with
    /// no automation changes nothing.
    #[test]
    fn overrides_reach_the_sound() {
        use crate::{AutoPoint, Command, Target};
        let volume = Target::Volume { channel: 1 };
        let p = Project::with_tracks(
            48_000,
            vec![Track {
                id: 1,
                clips: vec![Clip::new(Arc::new(Source::new(1, vec![0.5; 48_000])), 0)],
                ..Track::default()
            }],
        );
        let auto = Command::AddAutomation {
            target: volume,
            start: 0,
            length: 40_000,
            lane: None,
            points: Some(vec![AutoPoint::new(0, 0.75), AutoPoint::new(40_000, 0.75)]),
        };
        let auto = Arc::new(auto.apply(&p).unwrap());
        for (project, held) in [(auto, 0.0), (Arc::new(p), 0.5)] {
            let (mut player, mut handle) = player(project, 48_000, 2);
            let mut level = |handle: &mut PlayerHandle, msg| {
                handle.send(msg);
                let mut buf = vec![0.0f32; 2 * 4800];
                player.fill(&mut buf);
                (buf[2 * 4799] * 1e4).round() / 1e4
            };
            let play = PlayerMsg::Play {
                from: 0,
                to: 48_000,
                looping: None,
            };
            assert_eq!(level(&mut handle, play), 0.5);
            let msg = PlayerMsg::Override {
                target: volume,
                travel: 0.0,
            };
            assert_eq!(level(&mut handle, msg), held);
            assert_eq!(level(&mut handle, PlayerMsg::Release(Some(volume))), 0.5);
        }
    }

    #[test]
    fn same_rate_playback_is_the_render() {
        let p = project(48_000, 3000);
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 100,
            to: 2000,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 4000];
        for chunk in out.chunks_mut(2 * 480) {
            player.fill(chunk);
        }
        let want = crate::render(p, 100, 1900);
        assert_eq!(&out[..want.len()], &want[..]);
        assert!(out[want.len()..].iter().all(|&s| s == 0.0));
        assert!(!handle.playing());
        assert_eq!(handle.position(), 2000);
    }

    #[test]
    fn loops_back_until_stopped() {
        let p = project(48_000, 3000);
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 1500,
            to: 2000,
            looping: Some(0),
        });
        let mut out = vec![0.0; 2 * 2500];
        for chunk in out.chunks_mut(2 * 480) {
            player.fill(chunk);
        }
        // 500 frames to the loop end, then 0..2000 from the top.
        let mut want = crate::render(p.clone(), 1500, 500);
        want.extend(crate::render(p, 0, 2000));
        assert_eq!(out, want);
        assert!(handle.playing());
        // Exactly at the loop end again, so back at its start.
        assert_eq!(handle.position(), 0);
        handle.send(PlayerMsg::Stop);
        player.fill(&mut out[..8]);
        assert!(!handle.playing());
    }

    /// One short burst into a one second reverb.
    fn ringing() -> Arc<Project> {
        use crate::device::{Device, DeviceParams, ReverbParams};
        let samples: Vec<f32> = (0..2400).map(|i| (i % 50) as f32 / 100.0 - 0.25).collect();
        let reverb = DeviceParams::Reverb(ReverbParams {
            decay_s: 1.0,
            ..ReverbParams::default()
        });
        Arc::new(Project::with_tracks(
            48_000,
            vec![Track {
                clips: vec![Clip::new(Arc::new(Source::new(1, samples)), 0)],
                chain: vec![Device::new(9, reverb, 48_000)],
                ..Track::default()
            }],
        ))
    }

    fn loud(b: &[f32]) -> f32 {
        b.iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn tails_ring_on_after_stopping_until_the_next_play() {
        let p = ringing();
        let tail = p.tail_frames() as usize;
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        let play = || PlayerMsg::Play {
            from: 0,
            to: 2400,
            looping: None,
        };
        handle.send(play());
        let mut out = vec![0.0; 2 * 4800];
        player.fill(&mut out);
        // Stopped at the end, where the playhead stays, and still ringing:
        // exactly what a render running on past the clip gives.
        assert!(!handle.playing());
        assert_eq!(handle.position(), 2400);
        assert!(loud(&out[2 * 4000..]) > 1e-3, "no tail after the end");
        assert_eq!(out, crate::render(p.clone(), 0, 4800));
        // Playing again starts clean: the old tail is gone.
        handle.send(play());
        player.fill(&mut out);
        assert_eq!(out, crate::render(p.clone(), 0, 4800));
        // A stop mid-clip rings on too, without the rest of the clip.
        handle.send(play());
        player.fill(&mut out[..2 * 1200]);
        handle.send(PlayerMsg::Stop);
        player.fill(&mut out);
        assert!(!handle.playing());
        assert!(loud(&out[2 * 2400..]) > 1e-3, "no tail after a stop");
        // And it ends: silence once the tail has had its time.
        let mut rest = vec![0.0; 2 * (tail + 4800)];
        player.fill(&mut rest);
        assert_eq!(loud(&rest[2 * tail..]), 0.0);
    }

    #[test]
    fn tails_carry_over_the_loop_point() {
        let p = ringing();
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        // A loop of silence after one pass over the burst.
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 6000,
            looping: Some(4000),
        });
        let mut out = vec![0.0; 2 * 12_000];
        player.fill(&mut out);
        assert!(handle.playing());
        // The loop went round three times, and the tail ran straight
        // through as if the timeline had carried on.
        assert_eq!(out, crate::render(p, 0, 12_000));
        assert!(loud(&out[2 * 10_000..]) > 1e-3);
    }

    #[test]
    fn bounds_move_the_loop_without_seeking() {
        let p = project(48_000, 8000);
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 1000,
            to: 6000,
            looping: Some(1000),
        });
        let mut out = vec![0.0; 2 * 4000];
        player.fill(&mut out[..2 * 1000]);
        // At 2000, the loop end moves in to 4000: playback carries on.
        handle.send(PlayerMsg::Bounds {
            to: 4000,
            looping: Some(1000),
        });
        player.fill(&mut out[2 * 1000..]);
        let mut want = crate::render(p.clone(), 1000, 3000);
        want.extend(crate::render(p, 1000, 1000));
        assert_eq!(out, want);
        assert_eq!(handle.position(), 2000);
    }

    #[test]
    fn bounds_jump_into_a_loop_the_playhead_is_outside() {
        let p = project(48_000, 8000);
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 8000,
            looping: Some(0),
        });
        let mut out = vec![0.0; 2 * 1000];
        player.fill(&mut out);
        handle.send(PlayerMsg::Bounds {
            to: 6000,
            looping: Some(3000),
        });
        player.fill(&mut out);
        // After fading out, it plays from the loop start, and after fading
        // back in, exactly as rendered.
        let fade = (SEEK_FADE_SECONDS * 48_000.0).ceil() as usize;
        let want = crate::render(p, 3000, 1000);
        let n = 1000 - 2 * fade - 2;
        assert!((fade - 1..=fade + 1).any(|out_len| {
            out[2 * (1000 - n)..] == want[2 * (1000 - n - out_len)..2 * (1000 - out_len)]
        }));
    }

    #[test]
    fn a_jump_while_playing_fades_out_and_back_in() {
        // A steady level, so any step in the output is the jump's.
        let src = Arc::new(Source::new(1, vec![0.5; 8000]));
        let p = Arc::new(Project::with_tracks(
            48_000,
            vec![Track {
                clips: vec![Clip::new(src, 0)],
                ..Track::default()
            }],
        ));
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 8000,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 1000];
        player.fill(&mut out);
        let level = out[2 * 999];
        assert!(level > 0.1);
        handle.send(PlayerMsg::Play {
            from: 4000,
            to: 8000,
            looping: None,
        });
        player.fill(&mut out);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        // Down to silence and back, never in one step.
        let fade = SEEK_FADE_SECONDS * 48_000.0;
        let max_step = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_step <= level / fade as f32 * 1.01, "step {max_step}");
        assert!(left.iter().any(|&x| x.abs() < 1e-6));
        assert_eq!(*left.last().unwrap(), level);
        // It landed where asked: two fades after the jump.
        assert!(handle.position() >= 4000 + 1000 - 2 * fade as u64 - 2);
    }

    #[test]
    fn a_tiny_loop_is_stretched_to_the_minimum() {
        let p = project(48_000, 8000);
        let (mut player, mut handle) = player(p.clone(), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 100,
            to: 102,
            looping: Some(100),
        });
        let len = MIN_LOOP as usize;
        let mut out = vec![0.0; 2 * 2 * len];
        player.fill(&mut out);
        let mut want = crate::render(p.clone(), 100, len);
        want.extend(crate::render(p, 100, len));
        assert_eq!(out, want);
    }

    #[test]
    fn meters_each_track_after_its_volume_and_pan() {
        // Peak sample 0.49; one track at half volume panned hard left, one muted.
        let samples: Vec<f32> = (0..3000).map(|i| (i % 50) as f32 / 100.0).collect();
        let src = Arc::new(Source::new(1, samples));
        let p = Arc::new(Project::with_tracks(
            48_000,
            vec![
                Track {
                    clips: vec![Clip::new(src.clone(), 0)],
                    gain: 0.5,
                    pan: -1.0,
                    ..Track::default()
                },
                Track {
                    clips: vec![Clip::new(src, 0)],
                    muted: true,
                    ..Track::default()
                },
            ],
        ));
        let (mut player, mut handle) = player(p, 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 3000,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 480];
        player.fill(&mut out);
        assert_eq!(handle.take_peaks(2), vec![[0.245, 0.0], [0.0, 0.0]]);
        // Reading resets them.
        assert_eq!(handle.take_peaks(1), vec![[0.0, 0.0]]);
    }

    #[test]
    fn resamples_to_the_device_rate() {
        let (mut player, mut handle) = player(project(44_100, 44_100), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 44_100,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 1024];
        for _ in 0..46 {
            player.fill(&mut out);
        }
        // 46 * 1024 device frames at 48k is about 43_281 source frames.
        let pos = handle.position();
        assert!((43_200..43_400).contains(&pos), "{pos}");
        assert!(handle.playing());
    }

    #[test]
    fn swapped_snapshots_come_back_to_the_handle() {
        let (mut player, mut handle) = player(project(48_000, 10), 48_000, 1);
        let p2 = project(48_000, 20);
        handle.send(PlayerMsg::Project(p2.clone()));
        let mut out = [0.0; 8];
        player.fill(&mut out);
        assert!(Arc::ptr_eq(player.renderer.project(), &p2));
        assert_eq!(handle.garbage.slots(), 1);
        handle.collect();
        assert_eq!(handle.garbage.slots(), 0);
    }

    #[test]
    fn a_clip_moved_while_playing_crossfades_and_comes_back() {
        let src = Arc::new(Source::new(1, vec![0.5; 48_000]));
        let a = Project::with_tracks(
            48_000,
            vec![Track {
                clips: vec![Clip::new(src, 0)],
                ..Track::default()
            }],
        );
        let mut b = a.clone();
        b.tracks[0].clips[0].start = 100_000;
        let (mut player, mut handle) = player(Arc::new(a), 48_000, 2);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 200_000,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 1000];
        player.fill(&mut out);
        handle.send(PlayerMsg::Project(Arc::new(b)));
        player.fill(&mut out);
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let fade = crate::render::EDIT_FADE_SECONDS * 48_000.0;
        let max_step = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_step <= 0.5 / fade as f32 * 1.01, "step {max_step}");
        assert_eq!(*left.last().unwrap(), 0.0);
        // Moved, not seeked: the playhead carried on.
        assert!(handle.position() >= 2000 - 300);
        // The old snapshot is handed back once the crossfade is over.
        player.fill(&mut out);
        assert!(handle.garbage.slots() >= 1);
    }

    #[test]
    fn the_analyser_hears_the_tapped_track() {
        // A 1500 Hz sine (32 frames a cycle), on track 7 through a flat EQ,
        // device 70.
        let samples: Vec<f32> = (0..24_000)
            .map(|i| (0.5 * (2.0 * std::f64::consts::PI * i as f64 / 32.0).sin()) as f32)
            .collect();
        let p = Arc::new(Project::with_tracks(
            48_000,
            vec![Track {
                id: 7,
                clips: vec![Clip::new(Arc::new(Source::new(1, samples)), 0)],
                chain: vec![crate::device::Device::eq(70, &[], 48_000)],
                ..Track::default()
            }],
        ));
        let (mut pl, mut handle) = player(p.clone(), 48_000, 2);
        assert!(handle.spectrum(Some(70), 48_000).is_none());
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 24_000,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 480];
        for _ in 0..30 {
            pl.fill(&mut out);
        }
        let s = handle.spectrum(Some(70), 48_000).unwrap();
        let (i, top) =
            s.db.iter()
                .enumerate()
                .fold((0, f32::MIN), |m, (i, &d)| if d > m.1 { (i, d) } else { m });
        let hz = s.from_hz * (s.to_hz / s.from_hz).powf(i as f64 / (s.db.len() - 1) as f64);
        assert!((hz / 1500.0 - 1.0).abs() < 0.03, "peak at {hz} Hz");
        assert!((top + 6.0).abs() < 1.0, "a -6 dB sine reads {top} dB");
        // Tapping doesn't change what plays (no EQ here, so it's exact
        // to within float rounding).
        let (mut pl, mut handle) = player(p.clone(), 48_000, 2);
        handle.spectrum(Some(70), 48_000);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 960,
            looping: None,
        });
        let mut out = vec![0.0; 2 * 960];
        pl.fill(&mut out);
        let want = crate::render(p, 0, 960);
        assert!(out.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-6));
    }
}
