//! How the renderer follows automation: the audio thread's side of
//! [`crate::automation`].
//!
//! While a project has automation, the renderer's chunks end on a grid fixed
//! to the timeline ([`grid_after`]), wherever playback started. At each
//! chunk a control heads for its curve's value at the next grid line, and
//! arrives exactly there, so it lands on the curve with no lag and plays the
//! same from anywhere.
//!
//! Where a value would jump for another reason (a loop going round, an edit,
//! an override) the control *glides*: until the first grid line at least
//! [`crate::render::RAMP_SECONDS`] on, it heads for the curve's value there
//! instead.
//!
//! Nothing here allocates, locks or blocks: the tables have a fixed size.

use crate::automation::{Automation, Target, PAN, SEND, VOLUME};
use crate::device::{Device, DeviceParams, Effect};
use crate::model::{Project, Track, MASTER};
use crate::render::CHUNK;

/// Controls that can be overridden at once.
pub const MAX_OVERRIDES: usize = 32;
/// Glides kept apart; with more, everything glides.
const GLIDES: usize = 64;

/// The first grid line after `pos`.
pub(crate) fn grid_after(pos: u64) -> u64 {
    pos - pos % CHUNK as u64 + CHUNK as u64
}

/// The first grid line at or after `pos`.
fn grid_from(pos: u64) -> u64 {
    pos.next_multiple_of(CHUNK as u64)
}

/// What moves as one: a device's settings share a ramp, as do a channel's
/// volume and pan.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Device(u64),
    Channel(u64),
    Send(u64, u64),
}

impl Part {
    fn of(target: Target) -> Part {
        match target {
            Target::DeviceParam { device, .. } | Target::DeviceOn { device } => {
                Part::Device(device)
            }
            Target::Volume { channel } | Target::Pan { channel } => Part::Channel(channel),
            Target::Send { from, to } => Part::Send(from, to),
        }
    }
}

/// What the renderer remembers between chunks to follow automation.
pub(crate) struct Follow {
    /// Controls turned by hand and where to, as travel; `nover` in use.
    overrides: [(Target, f64); MAX_OVERRIDES],
    nover: usize,
    /// Parts gliding and the grid line they arrive at; `nglide` in use.
    glides: [(Part, u64); GLIDES],
    nglide: usize,
    /// Everything glides until here.
    all: u64,
    /// Values stay as at this frame: after a stop, while tails ring.
    frozen: Option<u64>,
}

impl Follow {
    pub fn new() -> Follow {
        Follow {
            overrides: [(Target::Volume { channel: MASTER }, 0.0); MAX_OVERRIDES],
            nover: 0,
            glides: [(Part::Channel(MASTER), 0); GLIDES],
            nglide: 0,
            all: 0,
            frozen: None,
        }
    }

    /// Back on the timeline, with no glides: starting to play.
    pub fn restart(&mut self) {
        self.nglide = 0;
        self.all = 0;
        self.frozen = None;
    }

    /// Holds every value where it was heading at `pos`.
    pub fn freeze(&mut self, pos: u64) {
        self.frozen = Some(grid_from(pos));
    }

    /// From `pos`, everything glides for at least `ramp` frames.
    pub fn glide_all(&mut self, pos: u64, ramp: u32) {
        self.nglide = 0;
        self.all = grid_from(pos + ramp as u64);
    }

    pub fn glide(&mut self, part: Part, pos: u64, ramp: u32) {
        let until = grid_from(pos + ramp as u64);
        let used = &self.glides[..self.nglide];
        // Its own slot, or one that is over.
        let slot = used
            .iter()
            .position(|g| g.0 == part)
            .or_else(|| used.iter().position(|g| g.1 <= pos));
        if let Some(i) = slot {
            self.glides[i] = (part, until);
        } else if self.nglide < GLIDES {
            self.glides[self.nglide] = (part, until);
            self.nglide += 1;
        } else {
            self.glide_all(pos, ramp);
        }
    }

    /// The grid line `part` glides to from `pos`, if it does.
    fn gliding(&self, part: Part, pos: u64) -> Option<u64> {
        let own = self.glides[..self.nglide]
            .iter()
            .find(|g| g.0 == part)
            .map_or(0, |g| g.1);
        Some(own.max(self.all)).filter(|&t| t > pos)
    }

    /// Holds `target` at `travel` in place of its curve. False when too many
    /// are held already.
    pub fn hold(&mut self, target: Target, travel: f64, pos: u64, ramp: u32) -> bool {
        let used = &mut self.overrides[..self.nover];
        if let Some(o) = used.iter_mut().find(|o| o.0 == target) {
            o.1 = travel;
        } else if self.nover < MAX_OVERRIDES {
            self.overrides[self.nover] = (target, travel);
            self.nover += 1;
        } else {
            return false;
        }
        self.glide(Part::of(target), pos, ramp);
        true
    }

    /// Back to the curve, for one control or all of them.
    pub fn release(&mut self, target: Option<Target>, pos: u64, ramp: u32) {
        let mut i = 0;
        while i < self.nover {
            let t = self.overrides[i].0;
            if target.is_none_or(|x| x == t) {
                self.overrides[i] = self.overrides[self.nover - 1];
                self.nover -= 1;
                self.glide(Part::of(t), pos, ramp);
            } else {
                i += 1;
            }
        }
    }

    fn held(&self, target: Target) -> Option<f64> {
        self.overrides[..self.nover]
            .iter()
            .find(|o| o.0 == target)
            .map(|o| o.1)
    }

    /// Glides what `new` changes from `old`, whose values were playing.
    pub fn edited(&mut self, old: &Project, new: &Project, pos: u64, ramp: u32) {
        let Some(now) = new.automation() else { return };
        let Some(was) = old.automation() else {
            self.glide_all(pos, ramp);
            return;
        };
        for c in now.curves() {
            if !was.curve(c.target).is_some_and(|w| w.same(c)) {
                self.glide(Part::of(c.target), pos, ramp);
            }
        }
        // One that lost its curve goes back to its own value.
        for c in was.curves() {
            if now.curve(c.target).is_none() {
                self.glide(Part::of(c.target), pos, ramp);
            }
        }
        // Settings changed by hand next to automated ones.
        for a in now.devices() {
            let x = old.devices().find(|(_, d)| d.id == a.id);
            let y = new.devices().find(|(_, d)| d.id == a.id);
            if let (Some((_, x)), Some((_, y))) = (x, y) {
                if x.params() != y.params() {
                    self.glide(Part::Device(a.id), pos, ramp);
                }
            }
        }
        if old.master_gain != new.master_gain {
            self.glide(Part::Channel(MASTER), pos, ramp);
        }
        for t in &new.tracks {
            let Some(o) = old.track(t.id) else { continue };
            if (o.gain, o.pan) != (t.gain, t.pan) {
                self.glide(Part::Channel(t.id), pos, ramp);
            }
            for s in &t.sends {
                if !o.sends.contains(s) {
                    self.glide(Part::Send(t.id, s.to), pos, ramp);
                }
            }
        }
    }
}

/// A frame values are taken at, and how long they have to get there.
#[derive(Clone, Copy)]
pub(crate) struct When {
    t: u64,
    pub ramp: u32,
}

/// The automated values of one chunk.
#[derive(Clone, Copy)]
pub(crate) struct Values<'a> {
    pub auto: &'a Automation,
    pub follow: &'a Follow,
    /// The chunk's first frame.
    pub pos: u64,
}

impl<'a> Values<'a> {
    /// `None` for a project with no automation.
    pub fn of(p: &'a Project, follow: &'a Follow, pos: u64) -> Option<Values<'a>> {
        Some(Values {
            auto: p.automation()?,
            follow,
            pos,
        })
    }

    /// Where values are as the chunk starts, when nothing played before.
    pub fn start(&self) -> When {
        When {
            t: self.pos,
            ramp: 0,
        }
    }

    /// Where `part` is heading.
    pub fn goal(&self, part: Part) -> When {
        let until = self
            .follow
            .gliding(part, self.pos)
            .unwrap_or_else(|| grid_after(self.pos));
        When {
            t: self.follow.frozen.unwrap_or(until),
            ramp: (until - self.pos) as u32,
        }
    }

    /// As [`Values::goal`], but no sooner than the grid line `until`.
    pub fn goal_by(&self, part: Part, until: u64) -> When {
        let g = self.goal(part);
        if until <= self.pos + g.ramp as u64 {
            return g;
        }
        When {
            t: self.follow.frozen.unwrap_or(until),
            ramp: (until - self.pos) as u32,
        }
    }

    /// The travel of an automated control; `None` when it has its own value.
    fn travel(&self, target: Target, w: When) -> Option<f64> {
        let c = self.auto.curve(target)?;
        self.follow.held(target).or_else(|| c.at(w.t))
    }

    pub fn automates(&self, target: Target) -> bool {
        self.auto.curve(target).is_some()
    }

    /// A channel's volume (linear) and pan.
    pub fn mix(&self, track: &Track, w: When) -> (f32, f32) {
        let channel = track.id;
        (
            self.volume(channel, track.gain, w),
            self.travel(Target::Pan { channel }, w)
                .map_or(track.pan, |t| PAN.value(t)),
        )
    }

    pub fn volume(&self, channel: u64, own: f32, w: When) -> f32 {
        self.travel(Target::Volume { channel }, w)
            .map_or(own, |t| VOLUME.gain(t) as f32)
    }

    pub fn send(&self, from: u64, to: u64, own: f32, w: When) -> f32 {
        self.travel(Target::Send { from, to }, w)
            .map_or(own, |t| SEND.gain(t) as f32)
    }

    /// Whether a device is heard. One with an automated setting is whenever
    /// its power is on, so its tail carries through a curve that touches
    /// "does nothing".
    pub fn heard(&self, d: &Device, w: When) -> bool {
        let on = self
            .travel(Target::DeviceOn { device: d.id }, w)
            .map_or(d.on, |t| t > 0.5);
        on && (self.auto.device(d.id).is_some() || d.params().active())
    }

    /// Runs `f` on the device's effect with its settings as automated at
    /// `w`, or not at all if another thread is in it. `None` when none of
    /// its settings are automated.
    pub fn with_params<R>(
        &self,
        d: &Device,
        w: When,
        f: impl FnOnce(&mut dyn Effect, &DeviceParams) -> R,
    ) -> Option<Option<R>> {
        let a = self.auto.device(d.id)?;
        let Ok(mut spare) = a.spare.try_lock() else {
            return Some(None);
        };
        for &(field, i) in &a.fields {
            let c = &self.auto.curves()[i];
            let v = self
                .travel(c.target, w)
                .map_or_else(|| d.params().field(field), |t| c.info.value(t));
            spare.set_field(field, v);
        }
        Some(d.with_fx(|fx, _| f(fx, &spare)))
    }
}

/// Seconds that devices held by hand ring on past what the project's tail
/// allows for.
pub(crate) fn held_tail(auto: &Automation, follow: &Follow, bpm: f64) -> f64 {
    auto.devices()
        .iter()
        .filter(|a| {
            follow.overrides[..follow.nover]
                .iter()
                .any(|o| Part::of(o.0) == Part::Device(a.id))
        })
        .filter_map(|a| Some((a.spare.try_lock().ok()?.tail(bpm) - a.tail).max(0.0)))
        .sum()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::automation::{AutoPoint, AutoShape, ParamKey};
    use crate::command::Command;
    use crate::device::{FilterParams, ReverbParams, UtilityParams};
    use crate::model::{Clip, Source};
    use crate::player::{player, PlayerMsg};
    use crate::render::{render, Renderer, OUT_CHANNELS};

    const RATE: u32 = 48_000;
    /// 20 ms, and the most a glide is rounded up to the grid.
    const RAMP: usize = 960;
    const GLIDE: usize = RAMP + CHUNK;
    const VOL: Target = Target::Volume { channel: 1 };

    /// Track 1 plays two seconds of `samples` through `chain`.
    fn track(samples: impl Fn(usize) -> f32, chain: Vec<Device>) -> Project {
        let samples: Vec<f32> = (0..2 * RATE as usize).map(samples).collect();
        let mut p = Project::with_tracks(
            RATE,
            vec![Track {
                id: 1,
                clips: vec![Clip::new(Arc::new(Source::new(1, samples)), 0)],
                chain,
                ..Track::default()
            }],
        );
        p.next_id = 100;
        p
    }

    fn steady() -> Project {
        track(|_| 0.5, vec![])
    }

    /// 100 Hz between -0.5 and 0.5: 0.0042 a frame at most.
    fn triangle(i: usize) -> f32 {
        let ph = (i % 480) as f32 / 480.0;
        (if ph < 0.5 { ph } else { 1.0 - ph }) * 2.0 - 0.5
    }

    fn device(id: u64, params: DeviceParams) -> Device {
        Device::new(id, params, RATE)
    }

    fn param(device: u64, key: &str) -> Target {
        Target::DeviceParam {
            device,
            param: ParamKey::new(key).unwrap(),
        }
    }

    fn pt(at: u64, value: f64, shape: AutoShape) -> AutoPoint {
        AutoPoint {
            shape,
            ..AutoPoint::new(at, value)
        }
    }

    fn drive(p: Project, target: Target, start: u64, length: u64, points: &[AutoPoint]) -> Project {
        Command::AddAutomation {
            target,
            start,
            length,
            lane: None,
            points: Some(points.to_vec()),
        }
        .apply(&p)
        .unwrap()
    }

    /// `drive` from one value to another in a straight line.
    fn sweep(p: Project, target: Target, start: u64, length: u64, from: f64, to: f64) -> Project {
        let points = [AutoPoint::new(0, from), AutoPoint::new(length, to)];
        drive(p, target, start, length, &points)
    }

    fn left(out: &[f32]) -> Vec<f32> {
        out.iter().step_by(OUT_CHANNELS).copied().collect()
    }

    fn play(r: &mut Renderer, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; frames * OUT_CHANNELS];
        for c in out.chunks_mut(200 * OUT_CHANNELS) {
            r.process(c);
        }
        left(&out)
    }

    fn at(p: &Project, start: u64) -> Renderer {
        Renderer::new(Arc::new(p.detached()), start)
    }

    fn max_step(x: &[f32]) -> f32 {
        x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
    }

    #[test]
    fn a_volume_lands_on_its_curve_at_every_grid_line() {
        let p = sweep(steady(), VOL, 1000, 20_000, 0.75, 0.0);
        let out = left(&render(Arc::new(p.clone()), 0, 30_000));
        assert_eq!(out[0], 0.5);
        for line in (256..30_000usize).step_by(256) {
            let want = p
                .automated_travel(VOL, line as u64)
                .map_or(1.0, |t| VOLUME.gain(t) as f32);
            assert_eq!(out[line - 1], 0.5 * want, "frame {line}");
        }
        assert_eq!(out[29_999], 0.0);
        assert!(max_step(&out) < 1e-3);
    }

    #[test]
    fn a_hold_jump_slopes_over_20_ms() {
        let hold = [
            pt(0, 0.75, AutoShape::Hold),
            pt(10_000, 0.0, AutoShape::Curve),
        ];
        let p = drive(steady(), VOL, 0, 20_000, &hold);
        let out = left(&render(Arc::new(p), 0, 12_000));
        assert_eq!(out[10_000 - RAMP - 256], 0.5);
        assert_eq!(out[10_240], 0.0);
        // The gain is the square of the travel, so at most twice as steep
        // as a straight fade.
        assert!(max_step(&out) <= 2.0 * 0.5 / RAMP as f32 * 1.01);
    }

    #[test]
    fn a_filter_sweep_has_no_steps() {
        let filter = || vec![device(10, DeviceParams::Filter(FilterParams::default()))];
        let base = track(triangle, filter());
        let quiet = max_step(&left(&render(Arc::new(base.clone()), 0, 48_000)));
        let cutoff = param(10, "cutoffHz");
        let p = sweep(base.clone(), cutoff, 0, 24_000, 1.0, 0.0);
        let out = left(&render(Arc::new(p), 0, 48_000));
        // The steepest is a corner of the triangle, through the filter.
        assert!(max_step(&out) <= quiet * 1.5, "{}", max_step(&out));
        // It did sweep: at 20 Hz next to nothing is left.
        assert!(out[40_000..].iter().all(|x| x.abs() < 0.03));
        // And jumping there and back in a hold clicks no more.
        let hold = [
            pt(0, 1.0, AutoShape::Hold),
            pt(9000, 0.2, AutoShape::Hold),
            pt(20_000, 1.0, AutoShape::Curve),
        ];
        let p = drive(base, cutoff, 0, 24_000, &hold);
        let out = left(&render(Arc::new(p), 0, 48_000));
        assert!(max_step(&out) <= quiet * 2.0, "{}", max_step(&out));
    }

    #[test]
    fn starting_in_the_middle_plays_the_same() {
        let p = sweep(steady(), VOL, 1000, 40_000, 0.0, 0.9);
        let p = sweep(p, Target::Pan { channel: 1 }, 0, 40_000, 0.0, 1.0);
        let p = sweep(p, Target::Volume { channel: 0 }, 5000, 9000, 0.75, 0.3);
        let whole = render(Arc::new(p.clone()), 0, 48_000);
        // On a grid line, to the bit; elsewhere, from the next line on, and
        // within a chunk's bend of the curve before it.
        for from in [0usize, 256 * 40, 256 * 40 + 100, 12_345] {
            let part = render(Arc::new(p.clone()), from as u64, 20_000);
            let line = from.next_multiple_of(256) - from;
            let want = &whole[from * 2..][..part.len()];
            assert_eq!(part[line * 2..], want[line * 2..], "from {from}");
            for (a, b) in part[..line * 2].iter().zip(want) {
                assert!((a - b).abs() < 1e-3);
            }
        }
        // Nor does it matter how the blocks fall.
        let mut r = at(&p, 0);
        assert_eq!(play(&mut r, 48_000), left(&whole));
    }

    #[test]
    fn a_device_started_in_the_middle_settles_to_the_same() {
        // A filter remembers what it heard, so it can only draw closer.
        let filter = vec![device(10, DeviceParams::Filter(FilterParams::default()))];
        let p = track(triangle, filter);
        let p = sweep(p, param(10, "cutoffHz"), 0, 48_000, 0.9, 0.4);
        let whole = left(&render(Arc::new(p.clone()), 0, 48_000));
        let from = 256 * 60;
        let part = left(&render(Arc::new(p), from as u64, 20_000));
        for (a, b) in part[2000..].iter().zip(&whole[from + 2000..]) {
            assert!((a - b).abs() < 1e-5, "{a} {b}");
        }
    }

    #[test]
    fn playback_is_the_export() {
        let reverb = device(10, DeviceParams::Reverb(ReverbParams::default()));
        let p = track(triangle, vec![reverb]);
        let p = sweep(p, param(10, "mix"), 0, 9000, 0.0, 1.0);
        let p = Arc::new(sweep(p, param(10, "decayS"), 3000, 9000, 0.2, 0.5));
        let want = render(p.clone(), 1000, 20_000);
        let (mut player, mut handle) = player(Arc::new(p.detached()), RATE, 2);
        handle.send(PlayerMsg::Play {
            from: 1000,
            to: 15_000,
            looping: None,
        });
        let mut out = vec![0.0; 20_000 * 2];
        for c in out.chunks_mut(480 * 2) {
            player.fill(c);
        }
        // Up to where the clips stop; after it the export has more of them.
        assert_eq!(out[..13_000 * 2], want[..13_000 * 2]);
    }

    #[test]
    fn past_the_end_the_curve_runs_on() {
        // The clip stops at 1 s; the volume keeps coming down over the
        // reverb's tail, in playback as in an export.
        let reverb = device(
            10,
            DeviceParams::Reverb(ReverbParams {
                mix: 1.0,
                ..ReverbParams::default()
            }),
        );
        let mut p = track(triangle, vec![reverb]);
        p.tracks[0].clips[0].len = 48_000;
        let p = Arc::new(sweep(p, VOL, 40_000, 20_000, 0.75, 0.0));
        let want = render(p.clone(), 0, 62_000);
        let (mut player, mut handle) = player(Arc::new(p.detached()), RATE, 2);
        handle.send(PlayerMsg::Play {
            from: 0,
            to: 48_000,
            looping: None,
        });
        let mut out = vec![0.0; 62_000 * 2];
        for c in out.chunks_mut(480 * 2) {
            player.fill(c);
        }
        assert_eq!(out, want);
        assert!(out[50_000 * 2..52_000 * 2].iter().any(|x| x.abs() > 1e-3));
        assert!(out[61_000 * 2..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_stop_freezes_the_values() {
        let reverb = device(
            10,
            DeviceParams::Reverb(ReverbParams {
                mix: 1.0,
                ..ReverbParams::default()
            }),
        );
        let p = sweep(track(triangle, vec![reverb]), VOL, 0, 30_000, 0.75, 0.0);
        let mut r = at(&p, 0);
        play(&mut r, 20_000);
        let mut free = at(&p, 0);
        play(&mut free, 20_000);
        for r in [&mut r, &mut free] {
            r.ring_out(true);
        }
        r.freeze();
        let (held, gone) = (play(&mut r, 24_000), play(&mut free, 24_000));
        assert!(held[20_000..].iter().any(|x| x.abs() > 1e-4));
        assert!(gone[20_000..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_loop_across_a_clips_end_does_not_step() {
        // Up at the end of the clip, down at its start.
        let mut p = steady();
        p.tracks[0].gain = 0.0;
        let p = sweep(p, VOL, 2000, 6000, 0.0, 0.75);
        let mut r = at(&p, 0);
        let mut out = play(&mut r, 9000);
        assert_eq!(*out.last().unwrap(), 0.5);
        r.jump(2100);
        out.extend(play(&mut r, 6900));
        assert!(
            max_step(&out) <= 0.5 / RAMP as f32 * 1.05,
            "{}",
            max_step(&out)
        );
        // Back on the curve 20 ms later, to the bit.
        let whole = left(&render(Arc::new(p), 0, 9000));
        let on = (2100 + RAMP).next_multiple_of(256);
        assert_eq!(out[9000 + on - 2100..], whole[on..]);
    }

    #[test]
    fn an_edit_under_the_playhead_does_not_step() {
        let a = sweep(steady(), VOL, 0, 40_000, 0.75, 0.75);
        let id = a.automation_clips().next().unwrap().1.id;
        let edits = [
            Command::SetAutomation {
                clip: id,
                points: vec![AutoPoint::new(0, 0.0)],
            },
            Command::MoveAutomation {
                clip: id,
                start: 30_000,
                lane: None,
            },
            Command::DeleteAutomation { clip: id },
            Command::Batch {
                label: None,
                commands: vec![
                    Command::DeleteAutomation { clip: id },
                    Command::SetTrackMix {
                        track: 1,
                        gain_db: Some(-96.0),
                        pan: None,
                        muted: None,
                        solo: None,
                    },
                ],
            },
            Command::SetTrackMix {
                track: 1,
                gain_db: None,
                pan: None,
                muted: Some(true),
                solo: None,
            },
        ];
        for (n, edit) in edits.iter().enumerate() {
            let mut b = edit.apply(&a).unwrap();
            if n == 1 {
                b.tracks[0].gain = 0.0;
            }
            for (x, y) in [(&a, &b), (&b, &a)] {
                let y = Arc::new(y.clone());
                let mut r = at(x, 0);
                let mut out = play(&mut r, 5100);
                assert!(r.swap_project(y.clone()).is_none());
                out.extend(play(&mut r, 5000));
                let step = max_step(&out);
                assert!(step <= 0.5 / RAMP as f32 * 1.05, "edit {n}: {step}");
                let want = left(&render(y, 0, 10_100));
                let on = 5100 + GLIDE;
                assert_eq!(out[on..], want[on..], "edit {n}");
            }
        }
    }

    #[test]
    fn other_controls_keep_to_their_curves_through_an_edit() {
        let p = steady();
        let p = sweep(p, Target::Volume { channel: 0 }, 0, 40_000, 0.75, 0.0);
        let a = sweep(p, VOL, 0, 40_000, 0.75, 0.75);
        let id = a.automation_clips().nth(1).unwrap().1.id;
        // The same curve again, moved to nowhere: nothing changes.
        let b = Command::TrimAutomation {
            clip: id,
            start: 0,
            length: 41_000,
        }
        .apply(&a)
        .unwrap();
        let mut r = at(&a, 0);
        let mut out = play(&mut r, 5100);
        r.swap_project(Arc::new(b));
        out.extend(play(&mut r, 5000));
        assert_eq!(out, left(&render(Arc::new(a), 0, 10_100)));
    }

    #[test]
    fn a_reverb_through_mix_0_keeps_its_tail() {
        let reverb = device(
            10,
            DeviceParams::Reverb(ReverbParams {
                decay_s: 6.0,
                ..ReverbParams::default()
            }),
        );
        let mut p = track(triangle, vec![reverb]);
        // Half a second of sound; the mix is at 0 over its end, for longer
        // than any fade, then up again.
        p.tracks[0].clips[0].len = 24_000;
        let hold = [
            pt(0, 1.0, AutoShape::Hold),
            pt(20_000, 0.0, AutoShape::Hold),
            pt(48_000, 1.0, AutoShape::Curve),
        ];
        let p = drive(p, param(10, "mix"), 0, 60_000, &hold);
        let out = left(&render(Arc::new(p), 0, 60_000));
        assert!(out[26_000..46_000].iter().all(|&x| x == 0.0));
        assert!(out[50_000..].iter().any(|x| x.abs() > 0.01));
        // No steeper as it opens than the tail is by itself.
        let tail = max_step(&out[50_000..]);
        assert!(max_step(&out[46_000..50_000]) <= tail);
    }

    #[test]
    fn power_fades_a_device_out_and_in() {
        let gain = device(
            10,
            DeviceParams::Utility(UtilityParams {
                gain_db: -96.0,
                ..UtilityParams::default()
            }),
        );
        let hold = [
            pt(0, 0.0, AutoShape::Hold),
            pt(9000, 1.0, AutoShape::Hold),
            pt(18_000, 0.0, AutoShape::Curve),
        ];
        let power = Target::DeviceOn { device: 10 };
        let p = drive(track(|_| 0.5, vec![gain]), power, 0, 20_000, &hold);
        let out = left(&render(Arc::new(p), 0, 24_000));
        assert_eq!((out[7900], out[10_500], out[19_500]), (0.5, 0.0, 0.5));
        assert!(max_step(&out) <= 0.5 / RAMP as f32 * 1.05);
    }

    #[test]
    fn sends_follow_their_curves() {
        let mut p = steady();
        p.tracks[0].sends = vec![crate::model::Send { to: 2, gain: 1.0 }];
        p.tracks.push(Track {
            id: 2,
            lane: false,
            ..Track::default()
        });
        let send = Target::Send { from: 1, to: 2 };
        let p = sweep(p, send, 0, 10_000, 0.75, 0.0);
        let out = left(&render(Arc::new(p.clone()), 0, 12_000));
        assert_eq!((out[0] > 0.48, out[11_000]), (true, 0.0));
        let gain = SEND.gain(p.automated_travel(send, 5120).unwrap()) as f32;
        assert_eq!(out[5119], 0.5 * gain);
    }

    #[test]
    fn an_override_wins_until_it_is_released() {
        let p = sweep(steady(), VOL, 0, 40_000, 0.75, 0.75);
        let mut r = at(&p, 0);
        let mut out = play(&mut r, 3000);
        assert!(r.hold_override(VOL, 0.0));
        out.extend(play(&mut r, 3000));
        assert_eq!(*out.last().unwrap(), 0.0);
        // It holds over a seek.
        r.settle();
        r.seek(6000);
        assert_eq!(play(&mut r, 3000), [0.0; 3000]);
        r.release_override(None);
        let back = play(&mut r, 3000);
        assert_eq!((back[0] < 0.01, back[GLIDE]), (true, 0.5));
        out.extend([0.0; 1]);
        out.extend(back);
        assert!(max_step(&out) <= 0.5 / RAMP as f32 * 1.05);
        // An export knows nothing of it, nor does a control with no curve.
        assert_eq!(left(&render(r.project().clone(), 0, 6000)), [0.5; 6000]);
        let mut r = at(&steady(), 0);
        r.hold_override(VOL, 0.0);
        assert_eq!(play(&mut r, 3000), [0.5; 3000]);
        // There is an end to how many are held.
        for i in 0..MAX_OVERRIDES as u64 - 1 {
            assert!(r.hold_override(Target::Volume { channel: 50 + i }, 0.5));
        }
        assert!(!r.hold_override(Target::Volume { channel: 9 }, 0.5));
        r.release_override(Some(VOL));
        assert!(r.hold_override(Target::Volume { channel: 9 }, 0.5));
    }

    #[test]
    fn a_lane_that_is_off_renders_as_no_automation() {
        let filter = vec![device(10, DeviceParams::Filter(FilterParams::default()))];
        let base = track(triangle, filter);
        let mut p = sweep(base.clone(), param(10, "cutoffHz"), 0, 9000, 0.2, 0.9);
        p.automation_lanes[0].on = false;
        let from = 77;
        assert_eq!(
            render(Arc::new(p), from, 9000),
            render(Arc::new(base), from, 9000)
        );
    }

    #[test]
    fn a_flat_new_clip_changes_nothing() {
        let mut p = steady();
        p.tracks[0].gain = crate::command::db_to_gain(-7.3);
        p.tracks[0].pan = 0.37;
        let mut q = p.clone();
        for target in [VOL, Target::Pan { channel: 1 }] {
            q = Command::AddAutomation {
                target,
                start: 1000,
                length: 5000,
                lane: None,
                points: None,
            }
            .apply(&q)
            .unwrap();
        }
        assert_eq!(render(Arc::new(q), 0, 9000), render(Arc::new(p), 0, 9000));
    }
}
