//! Limiter: nothing leaves louder than the ceiling. With a sidechain
//! ("Input from") it also ducks: while the key channel is over the duck
//! threshold, the volume is pulled down by as much as the key is over, so
//! a kick routed in pumps whatever the limiter sits on. The key is only
//! measured, never heard.
//!
//! Signal path: input gain → duck (keyed, with its own attack) → lookahead
//! delay → brickwall gain. The brickwall gain is the smallest gain any
//! sample in the lookahead window needs, averaged over that window, so it
//! arrives at each peak as a ramp instead of a step. With no lookahead it
//! acts on the sample itself: no latency, a harder edge on transients.

use serde::{Deserialize, Serialize};

use super::{db_gain, field, Field, Fx, Io, Ramp, CH};

/// Longest lookahead, ms.
pub const MAX_LOOKAHEAD_MS: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LimiterParams {
    /// Gain into the limiter, dB, -12 to 36: drive it for loudness.
    pub gain_db: f32,
    /// The loudest the output gets, dBFS, -24 to 0.
    pub ceiling_db: f32,
    /// How fast the gain comes back, ms, 1 to 2000. Shapes the pump when
    /// ducking.
    pub release_ms: f32,
    /// ms, 0 to 10. Delays the channel by as much.
    pub lookahead_ms: f32,
    /// Ducking: the key level where it starts, dBFS, -60 to 0.
    pub threshold_db: f32,
    /// Ducking: how fast it pulls down, ms, 0.1 to 100.
    pub attack_ms: f32,
    /// Ducking: the most it pulls down, dB, 0 to 60.
    pub depth_db: f32,
}

impl Default for LimiterParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            ceiling_db: -0.3,
            release_ms: 120.0,
            lookahead_ms: 0.0,
            threshold_db: -30.0,
            attack_ms: 2.0,
            depth_db: 24.0,
        }
    }
}

pub struct LimiterFx {
    gain: Ramp,
    ceiling: Ramp,
    thr: Ramp,
    depth: Ramp,
    /// Duck gain reduction, dB, 0 or below.
    duck: f32,
    /// The brickwall's gain before lookahead smoothing: instant down,
    /// released up.
    env: f32,
    /// The delayed audio, interleaved; `n` frames behind.
    delay: Box<[f32]>,
    /// Frames of lookahead in use, heading for the setting one frame at a
    /// time so a change doesn't jump the delay.
    n: usize,
    /// Frames until `n` may move again.
    hold: u32,
    /// Frames written, the index of the next one.
    t: u64,
    /// Sliding minimum of `env` over the last `n + 1` frames: a queue of
    /// (frame, value) with values rising toward the newest.
    mins: Box<[(u64, f32)]>,
    mhead: usize,
    mlen: usize,
    /// The last minimums, averaged over `count` frames.
    avg: Box<[f32]>,
    sum: f64,
    count: usize,
}

impl LimiterFx {
    /// Frames of capacity: the longest lookahead and one to spare.
    fn cap(&self) -> usize {
        self.avg.len()
    }
}

impl Fx for LimiterFx {
    type Params = LimiterParams;
    const NAME: &'static str = "Limiter";
    const ABOUT: &'static str = "holds the output under a ceiling; with a sidechain \
        (set_sidechain) it ducks while the key channel is over thresholdDb, by as much as \
        the key is over, up to depthDb: route a kick in to pump a bass or a bus";
    const ICON: &'static str = "dynamics";
    const SIDECHAIN: bool = true;
    const FIELDS: &'static [Field<LimiterParams>] = &[
        field!(LimiterParams, "Gain", "gainDb", gain_db, Db, -12.0, 36.0),
        field!(
            LimiterParams,
            "Ceiling",
            "ceilingDb",
            ceiling_db,
            Db,
            -24.0,
            0.0
        ),
        field!(
            LimiterParams,
            "Release",
            "releaseMs",
            release_ms,
            Ms,
            1.0,
            2000.0
        )
        .log(),
        field!(
            LimiterParams,
            "Lookahead",
            "lookaheadMs",
            lookahead_ms,
            Ms,
            0.0,
            MAX_LOOKAHEAD_MS
        )
        .fixed(),
        field!(
            LimiterParams,
            "Duck threshold",
            "thresholdDb",
            threshold_db,
            Db,
            -60.0,
            0.0
        ),
        field!(
            LimiterParams,
            "Duck attack",
            "attackMs",
            attack_ms,
            Ms,
            0.1,
            100.0
        )
        .log(),
        field!(
            LimiterParams,
            "Duck depth",
            "depthDb",
            depth_db,
            DbSpan,
            0.0,
            60.0
        ),
    ];

    fn new(rate: u32) -> Self {
        let cap = (MAX_LOOKAHEAD_MS as f64 * 0.001 * rate as f64).ceil() as usize + 2;
        Self {
            gain: Ramp::at(1.0),
            ceiling: Ramp::at(1.0),
            thr: Ramp::at(0.0),
            depth: Ramp::at(0.0),
            duck: 0.0,
            env: 1.0,
            delay: vec![0.0; cap * CH].into_boxed_slice(),
            n: 0,
            hold: 0,
            t: 0,
            mins: vec![(0, 1.0); cap].into_boxed_slice(),
            mhead: 0,
            mlen: 0,
            avg: vec![1.0; cap].into_boxed_slice(),
            sum: 0.0,
            count: 0,
        }
    }

    fn reset(&mut self, p: &LimiterParams) {
        self.gain.jump(db_gain(p.gain_db));
        self.ceiling.jump(db_gain(p.ceiling_db));
        self.thr.jump(p.threshold_db);
        self.depth.jump(p.depth_db);
        self.n = usize::MAX;
        self.clear();
    }

    fn clear(&mut self) {
        self.duck = 0.0;
        self.env = 1.0;
        self.delay.fill(0.0);
        self.t = 0;
        self.mlen = 0;
        self.mhead = 0;
        self.avg.fill(1.0);
        self.sum = 0.0;
        self.count = 0;
        self.hold = 0;
    }

    fn process(&mut self, p: &LimiterParams, io: &mut Io) -> f32 {
        let (ramp, rate) = (io.ramp, io.rate);
        self.gain.set(db_gain(p.gain_db), ramp);
        self.ceiling.set(db_gain(p.ceiling_db), ramp);
        self.thr.set(p.threshold_db, ramp);
        self.depth.set(p.depth_db, ramp);
        let cap = self.cap();
        let want = ((p.lookahead_ms as f64 * 0.001 * rate).round() as usize).min(cap - 2);
        if self.n == usize::MAX || ramp == 0 {
            // From silence: straight at the setting.
            self.n = want;
        }
        let coef = |ms: f32| (-1.0 / (ms as f64 * 0.001 * rate).max(1.0)).exp() as f32;
        let (att, rel) = (coef(p.attack_ms), coef(p.release_ms));
        let key = io.key;
        let mut most = 0.0f32;
        let frames = io.buf.as_chunks_mut::<CH>().0;
        for (i, f) in frames.iter_mut().enumerate() {
            let g = self.gain.next();
            let ceil = self.ceiling.next();
            let (thr, depth) = (self.thr.next(), self.depth.next());
            // Duck to the key: down by what it is over the threshold.
            let mut duck = 1.0;
            if let Some(k) = key {
                let x = k[i * 2].abs().max(k[i * 2 + 1].abs());
                let xdb = if x > 1e-9 { 20.0 * x.log10() } else { -180.0 };
                let target = (thr - xdb).clamp(-depth, 0.0);
                let a = if target < self.duck { att } else { rel };
                self.duck = target + (self.duck - target) * a;
                if self.duck > -1e-6 {
                    self.duck = self.duck.min(0.0);
                }
                duck = db_gain(self.duck);
            } else if self.duck != 0.0 {
                // The sidechain went: let go at the release.
                self.duck *= rel;
                if self.duck > -1e-3 {
                    self.duck = 0.0;
                }
                duck = db_gain(self.duck);
            }
            let (l, r) = (f[0] * g * duck, f[1] * g * duck);
            // The gain this frame needs, released from the last.
            let peak = l.abs().max(r.abs());
            let need = if peak > ceil { ceil / peak } else { 1.0 };
            self.env = if need < self.env {
                need
            } else {
                1.0 + (self.env - 1.0) * rel
            };
            // The lookahead moves toward its setting a frame at a time.
            if self.n != want {
                if self.hold == 0 {
                    self.n = if self.n < want {
                        self.n + 1
                    } else {
                        self.n - 1
                    };
                    self.hold = 32;
                } else {
                    self.hold -= 1;
                }
            }
            let n = self.n;
            // Smallest env over the last n + 1 frames.
            let t = self.t;
            while self.mlen > 0 {
                let back = (self.mhead + self.mlen - 1) % cap;
                if self.mins[back].1 >= self.env {
                    self.mlen -= 1;
                } else {
                    break;
                }
            }
            while self.mlen > 0 && self.mins[self.mhead].0 + (n as u64) < t {
                self.mhead = (self.mhead + 1) % cap;
                self.mlen -= 1;
            }
            if self.mlen == cap {
                self.mhead = (self.mhead + 1) % cap;
                self.mlen -= 1;
            }
            self.mins[(self.mhead + self.mlen) % cap] = (t, self.env);
            self.mlen += 1;
            let m = self.mins[self.mhead].1;
            // Its average over the last n frames (one, with no lookahead).
            let w = (t % cap as u64) as usize;
            self.avg[w] = m;
            self.sum += m as f64;
            self.count += 1;
            while self.count > n.max(1) {
                let old = (w + cap - (self.count - 1)) % cap;
                self.sum -= self.avg[old] as f64;
                self.count -= 1;
            }
            if t.is_multiple_of(4096) {
                // Keep the running sum exact.
                self.sum = (0..self.count)
                    .map(|k| self.avg[(w + cap - k) % cap] as f64)
                    .sum();
            }
            let lim = ((self.sum / self.count as f64) as f32).min(1.0);
            // The frame from n ago, at that gain.
            let d = &mut self.delay;
            d[w * CH] = l;
            d[w * CH + 1] = r;
            let rd = (w + cap - n) % cap;
            let (ol, or) = (d[rd * CH] * lim, d[rd * CH + 1] * lim);
            f[0] = ol.clamp(-ceil, ceil);
            f[1] = or.clamp(-ceil, ceil);
            self.t = t + 1;
            let gr = self.duck + 20.0 * lim.max(1e-9).log10();
            most = most.min(gr);
        }
        if most > -1e-4 {
            0.0
        } else {
            most
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn run(fx: &mut LimiterFx, p: &LimiterParams, buf: &mut [f32], key: Option<&[f32]>) -> f32 {
        let mut scratch = vec![0.0; buf.len()];
        let mut most = 0.0f32;
        for (i, block) in buf.chunks_mut(512).enumerate() {
            let key = key.map(|k| &k[i * 512..i * 512 + block.len()]);
            let mut io = Io {
                buf: block,
                key,
                scratch: &mut scratch,
                rate: RATE,
                bpm: 120.0,
                ramp: 960,
                fade: 960,
            };
            most = most.min(fx.process(p, &mut io));
        }
        most
    }

    /// A loud square with a quiet lead-in, interleaved.
    fn burst(frames: usize, level: f32) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let s = if (i / 37) % 2 == 0 { 1.0 } else { -1.0 };
                let v = if i < frames / 4 { 0.05 } else { level } * s;
                [v, v * 0.8]
            })
            .collect()
    }

    #[test]
    fn nothing_passes_the_ceiling_with_or_without_lookahead() {
        for look in [0.0, 1.5, 10.0] {
            let p = LimiterParams {
                ceiling_db: -6.0,
                gain_db: 12.0,
                lookahead_ms: look,
                ..LimiterParams::default()
            };
            let mut fx = LimiterFx::new(RATE as u32);
            fx.reset(&p);
            let mut buf = burst(9600, 0.9);
            let gr = run(&mut fx, &p, &mut buf, None);
            let ceil = db_gain(-6.0);
            let peak = buf.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak <= ceil + 1e-6, "lookahead {look}: peak {peak}");
            // It limits, and still fills the ceiling.
            assert!(gr < -6.0, "lookahead {look}: reduction {gr}");
            assert!(peak > ceil * 0.98, "lookahead {look}: peak {peak}");
        }
    }

    #[test]
    fn quiet_audio_passes_untouched_and_delayed_by_the_lookahead() {
        let p = LimiterParams {
            lookahead_ms: 1.0,
            ..LimiterParams::default()
        };
        let mut fx = LimiterFx::new(RATE as u32);
        fx.reset(&p);
        let dry = burst(4800, 0.05);
        let mut buf = dry.clone();
        assert_eq!(run(&mut fx, &p, &mut buf, None), 0.0);
        assert_eq!(buf[48 * 2..], dry[..dry.len() - 48 * 2]);
        let mut fx = LimiterFx::new(RATE as u32);
        let p = LimiterParams::default();
        fx.reset(&p);
        let mut buf = dry.clone();
        run(&mut fx, &p, &mut buf, None);
        assert_eq!(buf, dry);
    }

    #[test]
    fn a_key_over_the_threshold_ducks_and_lets_go() {
        let p = LimiterParams {
            threshold_db: -20.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            depth_db: 12.0,
            ..LimiterParams::default()
        };
        let mut fx = LimiterFx::new(RATE as u32);
        fx.reset(&p);
        let n = 48_000;
        // A steady pad, and a kick: loud for the first 100 ms.
        let mut buf = vec![0.25f32; n * 2];
        let key: Vec<f32> = (0..n * 2)
            .map(|i| if i / 2 < 4800 { 0.5 } else { 0.0 })
            .collect();
        let gr = run(&mut fx, &p, &mut buf, Some(&key));
        // The key is 14 dB over, capped at the 12 dB depth.
        assert!((gr + 12.0).abs() < 0.2, "reduction {gr}");
        let at = |ms: usize| buf[ms * 48 * 2];
        assert!((at(80) - 0.25 * db_gain(-12.0)).abs() < 0.005, "{}", at(80));
        // No step at the onset: the attack takes it down.
        assert!(buf[0] > 0.2);
        let step = buf
            .chunks(2)
            .zip(buf.chunks(2).skip(1))
            .fold(0.0f32, |m, (a, b)| m.max((a[0] - b[0]).abs()));
        assert!(step < 0.02, "step {step}");
        // And back to full once the kick is over.
        assert!((at(900) - 0.25).abs() < 1e-3, "{}", at(900));
        // The key itself is never heard: a silent input stays silent.
        let mut fx = LimiterFx::new(RATE as u32);
        fx.reset(&p);
        let mut silent = vec![0.0f32; n * 2];
        run(&mut fx, &p, &mut silent, Some(&key));
        assert!(silent.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn a_lookahead_change_glides() {
        let mut p = LimiterParams::default();
        let mut fx = LimiterFx::new(RATE as u32);
        fx.reset(&p);
        // A slow ramp: a jump in the delay would show as a step.
        let mut buf: Vec<f32> = (0..48_000)
            .flat_map(|i| {
                let v = (i % 4800) as f32 / 4800.0 * 0.5;
                [v, v]
            })
            .collect();
        run(&mut fx, &p, &mut buf[..9600], None);
        p.lookahead_ms = 5.0;
        run(&mut fx, &p, &mut buf[9600..48_000], None);
        let step = buf[9600..40_000]
            .chunks(2)
            .zip(buf[9600..40_000].chunks(2).skip(1))
            .filter(|(a, b)| a[0] <= b[0] + 0.25)
            .fold(0.0f32, |m, (a, b)| m.max((a[0] - b[0]).abs()));
        assert!(step < 0.001, "step {step}");
    }
}
