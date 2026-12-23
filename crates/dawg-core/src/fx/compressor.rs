//! Compressor: feed-forward, stereo-linked, soft knee, with a sidechain.

use serde::{Deserialize, Serialize};

use super::{db_gain, field, Field, Fx, Io, Ramp, CH};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CompParams {
    /// dBFS, -60 to 0.
    pub threshold_db: f32,
    /// 1 to 20 (20 is as good as a limiter).
    pub ratio: f32,
    /// ms, 0.05 to 200.
    pub attack_ms: f32,
    /// ms, 5 to 2000.
    pub release_ms: f32,
    /// dB, 0 (hard) to 24.
    pub knee_db: f32,
    /// dB, -12 to 24.
    pub makeup_db: f32,
    /// Wet share, 0 to 1: below 1 is parallel compression.
    pub mix: f32,
}

impl Default for CompParams {
    fn default() -> Self {
        Self {
            threshold_db: -18.0,
            ratio: 3.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            knee_db: 6.0,
            makeup_db: 0.0,
            mix: 1.0,
        }
    }
}

/// A compressor's running state: its gain reduction and smoothed settings.
pub struct CompFx {
    /// Gain reduction in dB, 0 or below.
    gr: f32,
    thr: Ramp,
    ratio: Ramp,
    knee: Ramp,
    makeup: Ramp,
    mix: Ramp,
}

impl Fx for CompFx {
    type Params = CompParams;
    const NAME: &'static str = "Compressor";
    const ABOUT: &'static str = "evens out the level; with a sidechain it ducks to another channel";
    const ICON: &'static str = "dynamics";
    const SIDECHAIN: bool = true;
    const FIELDS: &'static [Field<CompParams>] = &[
        field!(
            CompParams,
            "Threshold",
            "thresholdDb",
            threshold_db,
            Db,
            -60.0,
            0.0
        ),
        field!(CompParams, "Ratio", "ratio", ratio, Ratio, 1.0, 20.0).log(),
        field!(CompParams, "Attack", "attackMs", attack_ms, Ms, 0.05, 200.0).log(),
        field!(
            CompParams,
            "Release",
            "releaseMs",
            release_ms,
            Ms,
            5.0,
            2000.0
        )
        .log(),
        field!(CompParams, "Knee", "kneeDb", knee_db, DbSpan, 0.0, 24.0),
        field!(CompParams, "Makeup", "makeupDb", makeup_db, Db, -12.0, 24.0),
        field!(CompParams, "Mix", "mix", mix, Percent, 0.0, 1.0),
    ];

    fn active(p: &CompParams) -> bool {
        p.mix > 0.0
    }

    fn new(_rate: u32) -> Self {
        Self {
            gr: 0.0,
            thr: Ramp::at(0.0),
            ratio: Ramp::at(1.0),
            knee: Ramp::at(0.0),
            makeup: Ramp::at(0.0),
            mix: Ramp::at(1.0),
        }
    }

    fn reset(&mut self, c: &CompParams) {
        self.gr = 0.0;
        self.thr.jump(c.threshold_db);
        self.ratio.jump(c.ratio);
        self.knee.jump(c.knee_db);
        self.makeup.jump(c.makeup_db);
        self.mix.jump(c.mix);
    }

    fn clear(&mut self) {
        self.gr = 0.0;
    }

    /// Compresses the block, keyed by the sidechain or by itself.
    fn process(&mut self, c: &CompParams, io: &mut Io) -> f32 {
        let (ramp, rate, key) = (io.ramp, io.rate, io.key);
        self.thr.set(c.threshold_db, ramp);
        self.ratio.set(c.ratio, ramp);
        self.knee.set(c.knee_db, ramp);
        self.makeup.set(c.makeup_db, ramp);
        self.mix.set(c.mix, ramp);
        let coef = |ms: f32| (-1.0 / (ms as f64 * 0.001 * rate).max(1.0)).exp() as f32;
        let (att, rel) = (coef(c.attack_ms), coef(c.release_ms));
        let mut most = 0.0f32;
        let frames = io.buf.as_chunks_mut::<CH>().0;
        for (i, f) in frames.iter_mut().enumerate() {
            let (kl, kr) = match key {
                Some(k) => (k[i * 2], k[i * 2 + 1]),
                None => (f[0], f[1]),
            };
            let x = kl.abs().max(kr.abs());
            let xdb = if x > 1e-9 { 20.0 * x.log10() } else { -180.0 };
            let (t, r, w) = (self.thr.next(), self.ratio.next(), self.knee.next());
            let over = xdb - t;
            let target = if 2.0 * over <= -w {
                0.0
            } else if w > 0.0 && 2.0 * over < w {
                let k = over + w / 2.0;
                (1.0 / r - 1.0) * k * k / (2.0 * w)
            } else {
                (1.0 / r - 1.0) * over
            };
            let a = if target < self.gr { att } else { rel };
            self.gr = target + (self.gr - target) * a;
            if self.gr > -1e-6 {
                self.gr = self.gr.min(0.0);
            }
            most = most.min(self.gr);
            let g = db_gain(self.gr + self.makeup.next());
            let mix = self.mix.next();
            let k = 1.0 - mix + mix * g;
            f[0] *= k;
            f[1] *= k;
        }
        most
    }
}
