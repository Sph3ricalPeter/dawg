//! Reverb: a room made of eight delay lines feeding each other.
//!
//! Input → pre-delay → four allpass diffusers per side → a feedback delay
//! network of eight lines mixed through a Hadamard matrix, each with a low
//! pass for the highs dying sooner than the lows, and a slow wobble on its
//! length so the tail doesn't ring at fixed pitches. Each line's feedback
//! is set so the tail falls 60 dB in the decay time.

// Sides and lines are indexed across several arrays at once.
#![allow(clippy::needless_range_loop)]

use serde::{Deserialize, Serialize};

use super::{field, one_pole, Field, Fx, Io, Ramp, CH};

const LINES: usize = 8;
/// Line lengths in ms at size 1: spread so their echoes don't line up.
const LINE_MS: [f64; LINES] = [29.7, 37.1, 41.1, 43.7, 53.3, 59.9, 67.7, 73.1];
/// Diffuser lengths in ms, left then right.
const DIFF_MS: [[f64; 4]; 2] = [[4.77, 3.59, 12.73, 9.31], [5.03, 3.83, 12.11, 9.79]];
const DIFF_GAIN: [f32; 4] = [0.75, 0.75, 0.625, 0.625];
/// Size 0 to 1 scales the lines from this to `SIZE_MIN + SIZE_SPAN`.
const SIZE_MIN: f64 = 0.35;
const SIZE_SPAN: f64 = 1.25;
pub const MAX_PREDELAY_MS: f32 = 250.0;
/// Depth of the length wobble, ms.
const WOBBLE_MS: f64 = 0.18;
/// How long a change of size or pre-delay takes to fade in, seconds.
const MOVE_SECONDS: f64 = 0.04;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReverbParams {
    /// Wet share, 0 to 1. On a return channel, use 1.
    pub mix: f32,
    /// Room size, 0 to 1.
    pub size: f32,
    /// Seconds for the tail to fall 60 dB, 0.1 to 20.
    pub decay_s: f32,
    /// ms before the reverb starts, 0 to 250.
    pub predelay_ms: f32,
    /// Highs above this die sooner, Hz, 500 to 20000.
    pub damp_hz: f32,
    /// Lows below this stay out of the reverb, Hz, 20 to 2000.
    pub low_cut_hz: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            mix: 0.25,
            size: 0.5,
            decay_s: 2.0,
            predelay_ms: 10.0,
            damp_hz: 6000.0,
            low_cut_hz: 150.0,
        }
    }
}

/// A delay line read at a whole or fractional distance behind its write.
struct Line {
    buf: Box<[f32]>,
    w: usize,
}

impl Line {
    fn new(len: usize) -> Line {
        Line {
            buf: vec![0.0; len.max(4)].into_boxed_slice(),
            w: 0,
        }
    }

    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w += 1;
        if self.w == self.buf.len() {
            self.w = 0;
        }
    }

    /// The sample written `d` writes ago (1 is the last one), between
    /// samples by a straight line.
    #[inline]
    fn read(&self, d: f32) -> f32 {
        let n = self.buf.len();
        let d = d.clamp(1.0, (n - 2) as f32);
        let whole = d as usize;
        let frac = d - whole as f32;
        let i = (self.w + n - whole) % n;
        let j = if i == 0 { n - 1 } else { i - 1 };
        self.buf[i] + (self.buf[j] - self.buf[i]) * frac
    }

    #[inline]
    fn read_whole(&self, d: usize) -> f32 {
        let n = self.buf.len();
        self.buf[(self.w + n - d.clamp(1, n - 1)) % n]
    }
}

pub struct ReverbFx {
    rate: f64,
    mix: Ramp,
    pre: [Line; 2],
    /// Pre-delay in frames: where it's read now, and where a move in
    /// progress is fading from.
    pre_len: f32,
    pre_from: f32,
    diff: [[Line; 4]; 2],
    diff_len: [[usize; 4]; 2],
    lines: [Line; LINES],
    /// Each line's length in frames, and the lengths a move is fading
    /// from. A move never slides a length, which would bend the pitch of
    /// what's ringing: each line is read at the old length and the new,
    /// crossfading. A setting that keeps moving is followed one fade after
    /// another.
    len: [f32; LINES],
    len_from: [f32; LINES],
    /// How far the fade to `len` and `pre_len` is, 0 to 1; 1 when still.
    moved: f32,
    /// What each line's length loses per pass, for a 60 dB fall in the
    /// decay time, and what the old lengths lose while a move fades.
    fb: [Ramp; LINES],
    fb_from: [f32; LINES],
    /// The damping and the low cut, as low pass coefficients.
    damp: Ramp,
    cut: Ramp,
    /// Each line's low pass memory.
    lp: [f32; LINES],
    /// The wobble: a slow sine and cosine.
    osc: [f32; 2],
    /// Low cut memory per side.
    hp: [f32; 2],
    fresh: bool,
}

impl ReverbFx {
    fn targets(&self, p: &ReverbParams) -> (f32, [f32; LINES]) {
        let scale = SIZE_MIN + SIZE_SPAN * p.size as f64;
        let mut len = [0.0; LINES];
        for (l, ms) in len.iter_mut().zip(LINE_MS) {
            *l = (ms * scale * 0.001 * self.rate) as f32;
        }
        (
            (p.predelay_ms as f64 * 0.001 * self.rate).max(1.0) as f32,
            len,
        )
    }
}

impl Fx for ReverbFx {
    type Params = ReverbParams;
    const NAME: &'static str = "Reverb";
    const ABOUT: &'static str =
        "puts the sound in a room; on a return channel fed by sends, set mix to 1";
    const ICON: &'static str = "edit";
    const FIELDS: &'static [Field<ReverbParams>] = &[
        field!(ReverbParams, "Mix", "mix", mix, Percent, 0.0, 1.0),
        field!(ReverbParams, "Size", "size", size, Percent, 0.0, 1.0),
        field!(ReverbParams, "Decay", "decayS", decay_s, Seconds, 0.1, 20.0).log(),
        field!(
            ReverbParams,
            "Pre-delay",
            "predelayMs",
            predelay_ms,
            Ms,
            0.0,
            MAX_PREDELAY_MS
        ),
        field!(
            ReverbParams,
            "Damping",
            "dampHz",
            damp_hz,
            Hz,
            500.0,
            20_000.0
        )
        .log(),
        field!(
            ReverbParams,
            "Low cut",
            "lowCutHz",
            low_cut_hz,
            Hz,
            20.0,
            2000.0
        )
        .log(),
    ];

    fn active(p: &ReverbParams) -> bool {
        p.mix > 0.0
    }

    fn tail(p: &ReverbParams, _bpm: f64) -> f64 {
        p.decay_s as f64 + p.predelay_ms as f64 * 0.001
    }

    fn new(rate: u32) -> Self {
        let r = rate as f64;
        let frames = |ms: f64| (ms * 0.001 * r).ceil() as usize;
        let wobble = 2 * frames(WOBBLE_MS) + 4;
        let diff_len = DIFF_MS.map(|side| side.map(|ms| frames(ms).max(1)));
        Self {
            rate: r,
            mix: Ramp::at(0.0),
            pre: [(); 2].map(|_| Line::new(frames(MAX_PREDELAY_MS as f64) + 4)),
            pre_len: 1.0,
            pre_from: 1.0,
            diff: diff_len.map(|side| side.map(|n| Line::new(n + 2))),
            diff_len,
            lines: LINE_MS.map(|ms| Line::new(frames(ms * (SIZE_MIN + SIZE_SPAN)) + wobble)),
            len: [1.0; LINES],
            len_from: [1.0; LINES],
            moved: 1.0,
            fb: [Ramp::at(0.0); LINES],
            fb_from: [0.0; LINES],
            damp: Ramp::at(1.0),
            cut: Ramp::at(0.0),
            lp: [0.0; LINES],
            osc: [0.0, 1.0],
            hp: [0.0; 2],
            fresh: true,
        }
    }

    fn reset(&mut self, p: &ReverbParams) {
        self.mix.jump(p.mix);
        self.damp.jump(one_pole(p.damp_hz as f64, self.rate));
        self.cut.jump(one_pole(p.low_cut_hz as f64, self.rate));
        self.fresh = true;
        self.clear();
    }

    fn clear(&mut self) {
        for l in self
            .pre
            .iter_mut()
            .chain(self.diff.iter_mut().flatten())
            .chain(self.lines.iter_mut())
        {
            l.buf.fill(0.0);
        }
        self.lp = [0.0; LINES];
        self.hp = [0.0; 2];
        self.osc = [0.0, 1.0];
    }

    fn process(&mut self, p: &ReverbParams, io: &mut Io) -> f32 {
        let rate = self.rate;
        self.mix.set(p.mix, io.ramp);
        let (pre_to, len_to) = self.targets(p);
        let jump = self.fresh || io.ramp == 0;
        if jump {
            self.fresh = false;
            self.pre_len = pre_to;
            self.len = len_to;
            self.moved = 1.0;
        }
        let step = (1.0 / (MOVE_SECONDS * rate).max(1.0)) as f32;
        self.damp.set(one_pole(p.damp_hz as f64, rate), io.ramp);
        self.cut.set(one_pole(p.low_cut_hz as f64, rate), io.ramp);
        // Each pass through a line loses this much, for a 60 dB fall in
        // the decay time.
        let loss = |len: [f32; LINES]| {
            len.map(|l| 10f64.powf(-3.0 * l as f64 / (p.decay_s as f64 * rate)) as f32)
        };
        let ramp = if jump { 0 } else { io.ramp };
        for (fb, to) in self.fb.iter_mut().zip(loss(self.len)) {
            fb.set(to, ramp);
        }
        let w = (2.0 * std::f64::consts::PI * 0.9 / rate) as f32;
        let depth = (WOBBLE_MS * 0.001 * rate) as f32;
        let norm = 1.0 / (LINES as f32).sqrt();
        for f in io.buf.as_chunks_mut::<CH>().0 {
            let dry = [f[0], f[1]];
            // Pre-delay, then the diffusers smear each side.
            if self.moved >= 1.0 && (pre_to != self.pre_len || len_to != self.len) {
                // A new setting: fade to it from where things are.
                self.pre_from = self.pre_len;
                self.len_from = self.len;
                self.pre_len = pre_to;
                self.len = len_to;
                self.moved = 0.0;
                self.fb_from = self.fb.map(|fb| fb.cur);
                self.fb = loss(self.len).map(Ramp::at);
            }
            let moving = self.moved < 1.0;
            let t = self.moved;
            if moving {
                self.moved = (self.moved + step).min(1.0);
            }
            let mut x = [0.0f32; 2];
            for c in 0..2 {
                self.pre[c].write(dry[c]);
                let mut v = self.pre[c].read(self.pre_len);
                if moving {
                    let was = self.pre[c].read(self.pre_from);
                    v = was + (v - was) * t;
                }
                for k in 0..4 {
                    let line = &mut self.diff[c][k];
                    let d = line.read_whole(self.diff_len[c][k]);
                    let g = DIFF_GAIN[k];
                    let u = v + d * g;
                    line.write(u);
                    v = d - u * g;
                }
                x[c] = v;
            }
            let (damp, cut) = (self.damp.next(), self.cut.next());
            // The wobble: a slow circle.
            self.osc[0] += w * self.osc[1];
            self.osc[1] -= w * self.osc[0];
            // What comes out of the lines, with the highs damped.
            let mut out = [0.0f32; LINES];
            for k in 0..LINES {
                let wob = match k % 4 {
                    0 => self.osc[0],
                    1 => self.osc[1],
                    2 => -self.osc[0],
                    _ => -self.osc[1],
                };
                let wob = depth * (1.0 + wob);
                let mut v = self.lines[k].read(self.len[k] + wob);
                if moving {
                    let was = self.lines[k].read(self.len_from[k] + wob);
                    v = was + (v - was) * t;
                }
                let lp = self.lp[k] + (v - self.lp[k]) * damp;
                // Flushed before it becomes a denormal, which would slow
                // the tail's last moments to a crawl.
                self.lp[k] = if lp.abs() < 1e-18 { 0.0 } else { lp };
                out[k] = self.lp[k];
            }
            // Mixed into each other: a Hadamard matrix, every line into
            // every line at equal strength.
            let mut m = out;
            let mut h = 1;
            while h < LINES {
                let mut i = 0;
                while i < LINES {
                    for j in i..i + h {
                        let (a, b) = (m[j], m[j + h]);
                        m[j] = a + b;
                        m[j + h] = a - b;
                    }
                    i += h * 2;
                }
                h *= 2;
            }
            for k in 0..LINES {
                let fb = self.fb[k].next();
                let g = if moving {
                    self.fb_from[k] + (fb - self.fb_from[k]) * t
                } else {
                    fb
                };
                self.lines[k].write(x[k % 2] + m[k] * norm * g);
            }
            // Left and right hear different sums of the lines.
            let wl = out[0] - out[1] + out[2] - out[3] + out[4] - out[5] + out[6] - out[7];
            let wr = out[0] + out[1] - out[2] - out[3] + out[4] + out[5] - out[6] - out[7];
            let mut wet = [wl * 0.35, wr * 0.35];
            for c in 0..2 {
                self.hp[c] += (wet[c] - self.hp[c]) * cut;
                if self.hp[c].abs() < 1e-18 {
                    self.hp[c] = 0.0;
                }
                wet[c] -= self.hp[c];
            }
            let mix = self.mix.next();
            f[0] = dry[0] + (wet[0] - dry[0]) * mix;
            f[1] = dry[1] + (wet[1] - dry[1]) * mix;
        }
        0.0
    }
}

#[cfg(test)]
mod tests {
    /// Times `x` crosses zero going up.
    fn crossings(x: impl Iterator<Item = f32>) -> usize {
        let mut last = 0.0f32;
        x.filter(|&v| {
            let up = last <= 0.0 && v > 0.0;
            last = v;
            up
        })
        .count()
    }

    #[test]
    fn a_size_or_pre_delay_change_does_not_bend_the_pitch() {
        let mut p = ReverbParams {
            mix: 1.0,
            damp_hz: 1500.0,
            ..ReverbParams::default()
        };
        let mut fx = ReverbFx::new(RATE);
        fx.reset(&p);
        // A steady 500 Hz triangle (integers only).
        let mut buf: Vec<f32> = (0..RATE as usize)
            .flat_map(|i| {
                let ph = (i % 96) as i32;
                let v = (if ph < 48 { ph - 24 } else { 72 - ph }) as f32 / 120.0;
                [v, v]
            })
            .collect();
        let half = buf.len() / 2;
        run(&mut fx, &p, &mut buf[..half], 960);
        // Moved all the way, in steps as a knob being turned: the tone
        // comes out at its own pitch throughout, 500 cycles a second.
        let steps = 20;
        let each = half / steps;
        for (i, block) in buf[half..].chunks_mut(each).enumerate() {
            let t = (i + 1).min(steps) as f32 / steps as f32;
            p.size = 0.5 + 0.5 * t;
            p.predelay_ms = 10.0 + 150.0 * t;
            run(&mut fx, &p, block, 960);
        }
        for side in 0..2 {
            for win in buf[half..].chunks(4800 * 2) {
                let n = crossings(win.iter().skip(side).step_by(2).copied());
                assert!((47..=55).contains(&n), "{n} cycles in 100 ms");
            }
        }
    }

    use super::*;

    const RATE: u32 = 48_000;

    fn run(fx: &mut ReverbFx, p: &ReverbParams, buf: &mut [f32], ramp: u32) {
        let mut scratch = vec![0.0; 512];
        for block in buf.chunks_mut(512) {
            let mut io = Io {
                buf: block,
                key: None,
                scratch: &mut scratch,
                rate: RATE as f64,
                bpm: 120.0,
                ramp,
                fade: 960,
            };
            fx.process(p, &mut io);
        }
    }

    /// RMS of `buf` in dB.
    fn level(buf: &[f32]) -> f64 {
        let e: f64 = buf.iter().map(|&x| x as f64 * x as f64).sum::<f64>() / buf.len() as f64;
        10.0 * e.max(1e-30).log10()
    }

    /// A short burst of noise (integer hash), then silence.
    fn burst(frames: usize) -> Vec<f32> {
        let mut s = 12345u32;
        (0..frames * 2)
            .map(|i| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if i < 4800 * 2 {
                    ((s >> 16) as f32 / 32768.0 - 1.0) * 0.5
                } else {
                    0.0
                }
            })
            .collect()
    }

    #[test]
    fn the_tail_falls_60_db_in_about_the_decay_time() {
        for decay in [0.5f32, 2.0] {
            let p = ReverbParams {
                mix: 1.0,
                decay_s: decay,
                predelay_ms: 0.0,
                damp_hz: 20_000.0,
                low_cut_hz: 20.0,
                ..ReverbParams::default()
            };
            let mut fx = ReverbFx::new(RATE);
            fx.reset(&p);
            let n = RATE as usize * 4;
            let mut buf = burst(n);
            run(&mut fx, &p, &mut buf, 960);
            let at = |s: f32| {
                let i = (s * RATE as f32) as usize * 2;
                level(&buf[i..i + 4800])
            };
            // From just after the burst to one decay time later.
            let fall = at(0.15) - at(0.15 + decay);
            assert!((fall - 60.0).abs() < 12.0, "decay {decay}: fell {fall} dB");
            assert!(buf.iter().all(|x| x.is_finite() && x.abs() < 4.0));
            // Stereo: the sides differ.
            assert!(buf.chunks(2).any(|f| (f[0] - f[1]).abs() > 1e-3));
        }
    }

    #[test]
    fn dry_passes_at_no_mix_and_silence_stays_silent() {
        let p = ReverbParams {
            mix: 0.0,
            ..ReverbParams::default()
        };
        let mut fx = ReverbFx::new(RATE);
        fx.reset(&p);
        let dry = burst(9600);
        let mut buf = dry.clone();
        run(&mut fx, &p, &mut buf, 960);
        assert_eq!(buf, dry);
        let p = ReverbParams::default();
        let mut fx = ReverbFx::new(RATE);
        fx.reset(&p);
        let mut buf = vec![0.0f32; 9600];
        run(&mut fx, &p, &mut buf, 960);
        assert!(buf.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_size_change_does_not_click() {
        let mut p = ReverbParams {
            mix: 1.0,
            damp_hz: 2000.0,
            ..ReverbParams::default()
        };
        let mut fx = ReverbFx::new(RATE);
        fx.reset(&p);
        // A steady low tone: square at 100 Hz.
        let mut buf: Vec<f32> = (0..RATE as usize)
            .flat_map(|i| {
                let v = if (i / 240) % 2 == 0 { 0.2 } else { -0.2 };
                [v, v]
            })
            .collect();
        let half = buf.len() / 2;
        run(&mut fx, &p, &mut buf[..half], 960);
        let before = buf[half - 9600..half]
            .chunks(2)
            .zip(buf[half - 9600..half].chunks(2).skip(1))
            .fold(0.0f32, |m, (a, b)| m.max((a[0] - b[0]).abs()));
        p.size = 1.0;
        p.predelay_ms = 80.0;
        run(&mut fx, &p, &mut buf[half..], 960);
        let after = buf[half - 2..]
            .chunks(2)
            .zip(buf[half - 2..].chunks(2).skip(1))
            .fold(0.0f32, |m, (a, b)| m.max((a[0] - b[0]).abs()));
        assert!(after < before * 2.0 + 0.01, "step {after} vs {before}");
    }
}
