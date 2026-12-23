//! Delay: echoes, in time with the project's tempo or at a free time.
//!
//! Each side has a delay line that feeds back into itself through a low
//! and a high cut, so every repeat is a little darker and thinner. Ping
//! pong crosses the feedback: the echoes bounce left, right, left. A change
//! of time glides like a tape delay: the pitch bends, nothing clicks.

// Sides and lines are indexed across several arrays at once.
#![allow(clippy::needless_range_loop)]

use serde::{Deserialize, Serialize};

use super::{field, flag, one_pole, Field, Fx, Io, Ramp, CH};

/// Longest delay time, seconds.
pub const MAX_DELAY_S: f64 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DelayParams {
    /// Follow the tempo (`beats`) instead of `time_ms`.
    pub sync: bool,
    /// The delay in beats (quarter notes) when synced: 0.5 is an eighth,
    /// 0.75 a dotted eighth. 1/32 to 4.
    pub beats: f32,
    /// The delay in ms when not synced, 1 to 3000.
    pub time_ms: f32,
    /// How much of each echo feeds the next, 0 to 0.95.
    pub feedback: f32,
    /// Wet share, 0 to 1. On a return channel, use 1.
    pub mix: f32,
    /// Echoes bounce between left and right.
    pub ping_pong: bool,
    /// Each repeat loses the highs above this, Hz, 500 to 20000.
    pub high_cut_hz: f32,
    /// Each repeat loses the lows below this, Hz, 20 to 2000.
    pub low_cut_hz: f32,
}

impl Default for DelayParams {
    fn default() -> Self {
        Self {
            sync: true,
            beats: 0.75,
            time_ms: 350.0,
            feedback: 0.4,
            mix: 0.25,
            ping_pong: false,
            high_cut_hz: 8000.0,
            low_cut_hz: 150.0,
        }
    }
}

impl DelayParams {
    /// The delay time in seconds at `bpm`.
    pub fn seconds(&self, bpm: f64) -> f64 {
        let s = if self.sync {
            self.beats as f64 * 60.0 / bpm.max(1.0)
        } else {
            self.time_ms as f64 * 0.001
        };
        s.clamp(0.001, MAX_DELAY_S)
    }
}

pub struct DelayFx {
    rate: f64,
    /// One line per side.
    buf: [Box<[f32]>; 2],
    w: usize,
    /// The delay in frames, gliding to its setting.
    len: f32,
    feedback: Ramp,
    mix: Ramp,
    /// Ping pong's share, 0 to 1.
    cross: Ramp,
    /// The cuts, as low pass coefficients.
    hi: Ramp,
    lo: Ramp,
    /// Low pass and high pass memory per side.
    lp: [f32; 2],
    hp: [f32; 2],
    fresh: bool,
}

impl DelayFx {
    #[inline]
    fn read(&self, c: usize, d: f32) -> f32 {
        let b = &self.buf[c];
        let n = b.len();
        let whole = d as usize;
        let frac = d - whole as f32;
        let i = (self.w + n - whole) % n;
        let j = if i == 0 { n - 1 } else { i - 1 };
        b[i] + (b[j] - b[i]) * frac
    }
}

impl Fx for DelayFx {
    type Params = DelayParams;
    const NAME: &'static str = "Delay";
    const ABOUT: &'static str = "echoes: with sync, beats sets the time in quarter notes at \
        the project's tempo (0.5 an eighth, 0.75 a dotted eighth), else timeMs";
    const ICON: &'static str = "edit";
    const FIELDS: &'static [Field<DelayParams>] = &[
        flag!(DelayParams, "Sync", "sync", sync).fixed(),
        field!(DelayParams, "Beats", "beats", beats, Number, 0.03125, 4.0).fixed(),
        field!(DelayParams, "Time", "timeMs", time_ms, Ms, 1.0, 3000.0)
            .log()
            .fixed(),
        field!(
            DelayParams,
            "Feedback",
            "feedback",
            feedback,
            Percent,
            0.0,
            0.95
        ),
        field!(DelayParams, "Mix", "mix", mix, Percent, 0.0, 1.0),
        flag!(DelayParams, "Ping pong", "pingPong", ping_pong),
        field!(
            DelayParams,
            "High cut",
            "highCutHz",
            high_cut_hz,
            Hz,
            500.0,
            20_000.0
        )
        .log(),
        field!(
            DelayParams,
            "Low cut",
            "lowCutHz",
            low_cut_hz,
            Hz,
            20.0,
            2000.0
        )
        .log(),
    ];

    fn active(p: &DelayParams) -> bool {
        p.mix > 0.0
    }

    fn tail(p: &DelayParams, bpm: f64) -> f64 {
        // One echo, and as many more as it takes them to fall 60 dB.
        let t = p.seconds(bpm);
        let repeats = if p.feedback > 0.001 {
            (0.001f64.ln() / (p.feedback as f64).ln()).ceil()
        } else {
            0.0
        };
        t * (1.0 + repeats)
    }

    fn new(rate: u32) -> Self {
        let n = (MAX_DELAY_S * rate as f64).ceil() as usize + 4;
        Self {
            rate: rate as f64,
            buf: [(); 2].map(|_| vec![0.0; n].into_boxed_slice()),
            w: 0,
            len: 1.0,
            feedback: Ramp::at(0.0),
            mix: Ramp::at(0.0),
            cross: Ramp::at(0.0),
            hi: Ramp::at(1.0),
            lo: Ramp::at(0.0),
            lp: [0.0; 2],
            hp: [0.0; 2],
            fresh: true,
        }
    }

    fn reset(&mut self, p: &DelayParams) {
        self.feedback.jump(p.feedback);
        self.mix.jump(p.mix);
        self.cross.jump(if p.ping_pong { 1.0 } else { 0.0 });
        self.hi.jump(one_pole(p.high_cut_hz as f64, self.rate));
        self.lo.jump(one_pole(p.low_cut_hz as f64, self.rate));
        self.fresh = true;
        self.clear();
    }

    fn clear(&mut self) {
        for b in &mut self.buf {
            b.fill(0.0);
        }
        self.lp = [0.0; 2];
        self.hp = [0.0; 2];
    }

    fn process(&mut self, p: &DelayParams, io: &mut Io) -> f32 {
        let rate = self.rate;
        let ramp = io.ramp;
        self.feedback.set(p.feedback, ramp);
        self.mix.set(p.mix, ramp);
        self.cross.set(if p.ping_pong { 1.0 } else { 0.0 }, ramp);
        let n = self.buf[0].len();
        let to = ((p.seconds(io.bpm) * rate) as f32).clamp(1.0, (n - 3) as f32);
        if self.fresh || ramp == 0 {
            self.fresh = false;
            self.len = to;
        }
        // The time glides (about 120 ms) like a tape head moving.
        let glide = (1.0 - (-1.0 / (0.12 * rate)).exp()) as f32;
        self.hi.set(one_pole(p.high_cut_hz as f64, rate), ramp);
        self.lo.set(one_pole(p.low_cut_hz as f64, rate), ramp);
        for f in io.buf.as_chunks_mut::<CH>().0 {
            if self.len != to {
                self.len += (to - self.len) * glide;
                if (self.len - to).abs() < 1e-3 {
                    self.len = to;
                }
            }
            let dry = [f[0], f[1]];
            let mut wet = [self.read(0, self.len), self.read(1, self.len)];
            // Each repeat goes round through the cuts.
            let (hi, lo) = (self.hi.next(), self.lo.next());
            let mut back = [0.0f32; 2];
            for c in 0..2 {
                let lp = self.lp[c] + (wet[c] - self.lp[c]) * hi;
                self.lp[c] = if lp.abs() < 1e-18 { 0.0 } else { lp };
                let hp = self.hp[c] + (self.lp[c] - self.hp[c]) * lo;
                self.hp[c] = if hp.abs() < 1e-18 { 0.0 } else { hp };
                back[c] = self.lp[c] - self.hp[c];
            }
            let fb = self.feedback.next();
            let x = self.cross.next();
            // Straight: each side feeds itself. Ping pong: the input goes
            // in on the left as mono, the left feeds the right and the
            // right feeds the left.
            let mono = 0.5 * (dry[0] + dry[1]);
            let in_l = dry[0] + (mono - dry[0]) * x;
            let in_r = dry[1] * (1.0 - x);
            let fb_l = back[0] + (back[1] - back[0]) * x;
            let fb_r = back[1] * fb + (back[0] - back[1] * fb) * x;
            self.buf[0][self.w] = in_l + fb_l * fb;
            self.buf[1][self.w] = in_r + fb_r;
            self.w += 1;
            if self.w == n {
                self.w = 0;
            }
            wet[0] = back[0];
            wet[1] = back[1];
            let mix = self.mix.next();
            f[0] = dry[0] + (wet[0] - dry[0]) * mix;
            f[1] = dry[1] + (wet[1] - dry[1]) * mix;
        }
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn run(fx: &mut DelayFx, p: &DelayParams, buf: &mut [f32], bpm: f64) {
        let mut scratch = vec![0.0; 512];
        for block in buf.chunks_mut(512) {
            let mut io = Io {
                buf: block,
                key: None,
                scratch: &mut scratch,
                rate: RATE as f64,
                bpm,
                ramp: 960,
                fade: 960,
            };
            fx.process(p, &mut io);
        }
    }

    fn open(p: DelayParams) -> DelayParams {
        DelayParams {
            mix: 1.0,
            high_cut_hz: 20_000.0,
            low_cut_hz: 20.0,
            ..p
        }
    }

    /// The frame and level of the loudest sample on `side` in `from..to`.
    fn peak(buf: &[f32], side: usize, from: usize, to: usize) -> (usize, f32) {
        (from..to)
            .map(|i| (i, buf[i * 2 + side].abs()))
            .fold((0, 0.0), |m, x| if x.1 > m.1 { x } else { m })
    }

    #[test]
    fn echoes_land_on_the_beat_and_fall_by_the_feedback() {
        // A dotted eighth at 120 bpm: 375 ms, 18000 frames.
        let p = open(DelayParams {
            feedback: 0.5,
            ..DelayParams::default()
        });
        let mut fx = DelayFx::new(RATE);
        fx.reset(&p);
        let mut buf = vec![0.0f32; RATE as usize * 2 * 2];
        // A click a few frames wide, so the cuts barely touch it.
        for f in buf.chunks_mut(2).take(64) {
            f[0] = 0.8;
            f[1] = 0.8;
        }
        run(&mut fx, &p, &mut buf, 120.0);
        let (at1, l1) = peak(&buf, 0, 17_000, 19_000);
        let (at2, l2) = peak(&buf, 0, 35_000, 37_000);
        assert!((18_000..18_070).contains(&at1), "first echo at {at1}");
        assert!((36_000..36_070).contains(&at2), "second echo at {at2}");
        assert!((l2 / l1 - 0.5).abs() < 0.05, "{l1} then {l2}");
        // Nothing before the first echo: the dry is out at full mix.
        assert!(peak(&buf, 0, 0, 17_000).1 < 1e-6);
        // Half the tempo, twice the time.
        let mut fx = DelayFx::new(RATE);
        fx.reset(&p);
        let mut buf = vec![0.0f32; RATE as usize * 2 * 2];
        buf[0] = 0.8;
        buf[1] = 0.8;
        run(&mut fx, &p, &mut buf, 60.0);
        assert!(peak(&buf, 0, 0, 35_000).1 < 1e-6);
    }

    #[test]
    fn ping_pong_bounces_left_then_right() {
        let p = open(DelayParams {
            sync: false,
            time_ms: 100.0,
            feedback: 0.6,
            ping_pong: true,
            ..DelayParams::default()
        });
        let mut fx = DelayFx::new(RATE);
        fx.reset(&p);
        let mut buf = vec![0.0f32; RATE as usize * 2];
        for f in buf.chunks_mut(2).take(64) {
            f[0] = 0.8;
            f[1] = 0.8;
        }
        run(&mut fx, &p, &mut buf, 120.0);
        // 100 ms: left only. 200 ms: right only. 300 ms: left again.
        let near = |side, ms: usize| peak(&buf, side, ms * 48 - 100, ms * 48 + 200).1;
        assert!(near(0, 100) > 0.5 && near(1, 100) < 1e-4);
        assert!(near(1, 200) > 0.5 && near(0, 200) < 1e-4);
        assert!(near(0, 300) > 0.25 && near(1, 300) < 1e-4);
    }

    #[test]
    fn the_tail_covers_the_echoes() {
        let p = DelayParams {
            sync: false,
            time_ms: 250.0,
            feedback: 0.5,
            ..DelayParams::default()
        };
        // 10 repeats to fall 60 dB at half each, and the first.
        assert!((DelayFx::tail(&p, 120.0) - 2.75).abs() < 1e-6);
        assert_eq!(
            DelayFx::tail(&DelayParams { feedback: 0.0, ..p }, 120.0),
            0.25
        );
    }

    #[test]
    fn a_time_change_glides_without_a_click() {
        let mut p = open(DelayParams {
            sync: false,
            time_ms: 80.0,
            feedback: 0.0,
            ..DelayParams::default()
        });
        let mut fx = DelayFx::new(RATE);
        fx.reset(&p);
        // A slow triangle: a jump in the delay would show as a step.
        let mut buf: Vec<f32> = (0..RATE as usize)
            .flat_map(|i| {
                let ph = (i % 960) as f32 / 960.0;
                let v = if ph < 0.5 { ph } else { 1.0 - ph } * 0.8;
                [v, v]
            })
            .collect();
        let half = buf.len() / 2;
        run(&mut fx, &p, &mut buf[..half], 120.0);
        p.time_ms = 200.0;
        run(&mut fx, &p, &mut buf[half..], 120.0);
        let step = buf[8000 * 2..]
            .chunks(2)
            .zip(buf[8000 * 2..].chunks(2).skip(1))
            .fold(0.0f32, |m, (a, b)| m.max((a[0] - b[0]).abs()));
        // The triangle's own slope is 0.0017 a frame; gliding at most
        // doubles the speed it is read at.
        assert!(step < 0.006, "step {step}");
    }
}
