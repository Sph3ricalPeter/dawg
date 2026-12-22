//! Utility: gain, stereo width, mono, phase flips and a DC filter.

use serde::{Deserialize, Serialize};

use super::{field, flag, Field, Fx, Io, Ramp, CH};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UtilityParams {
    /// dB, -48 to 24; -96 is silence.
    pub gain_db: f32,
    /// 0 (mono) to 2; 1 leaves the stereo image alone.
    pub width: f32,
    pub mono: bool,
    pub flip_l: bool,
    pub flip_r: bool,
    /// A 5 Hz high pass that takes out DC offset.
    pub dc: bool,
}

impl Default for UtilityParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            width: 1.0,
            mono: false,
            flip_l: false,
            flip_r: false,
            dc: false,
        }
    }
}

/// Utility's smoothed gains and its DC filter's memory.
pub struct UtilFx {
    /// Left and right gain, phase flips included.
    gain: [Ramp; 2],
    /// Side level: 0 mono, 1 as is, 2 twice as wide.
    width: Ramp,
    /// How much of the DC-filtered signal is heard.
    dc: Ramp,
    /// Last input and output per side, for the DC filter.
    dz: [[f64; 2]; 2],
}

impl UtilFx {
    fn targets(u: &UtilityParams) -> ([f32; 2], f32, f32) {
        let g = crate::command::db_to_gain(u.gain_db);
        let sign = |flip: bool| if flip { -g } else { g };
        (
            [sign(u.flip_l), sign(u.flip_r)],
            if u.mono { 0.0 } else { u.width },
            if u.dc { 1.0 } else { 0.0 },
        )
    }
}

impl Fx for UtilFx {
    type Params = UtilityParams;
    const NAME: &'static str = "Utility";
    const ABOUT: &'static str = "gain, stereo width, mono, phase flips and a DC filter";
    const FIELDS: &'static [Field<UtilityParams>] = &[
        field!(UtilityParams, "Gain", "gainDb", gain_db, Db, -48.0, 24.0),
        field!(UtilityParams, "Width", "width", width, Percent, 0.0, 2.0),
        flag!(UtilityParams, "Mono", "mono", mono),
        flag!(UtilityParams, "Flip left", "flipL", flip_l),
        flag!(UtilityParams, "Flip right", "flipR", flip_r),
        flag!(UtilityParams, "DC filter", "dc", dc),
    ];

    fn clamp(u: &UtilityParams) -> UtilityParams {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        UtilityParams {
            // At or below the floor is silence, not -48 dB.
            gain_db: if fin(u.gain_db, 0.0) <= crate::command::MIN_GAIN_DB {
                crate::command::MIN_GAIN_DB
            } else {
                fin(u.gain_db, 0.0).clamp(-48.0, 24.0)
            },
            width: fin(u.width, 1.0).clamp(0.0, 2.0),
            ..*u
        }
    }

    fn active(u: &UtilityParams) -> bool {
        *u != UtilityParams::default()
    }

    fn new(_rate: u32) -> Self {
        Self {
            gain: [Ramp::at(1.0); 2],
            width: Ramp::at(1.0),
            dc: Ramp::at(0.0),
            dz: [[0.0; 2]; 2],
        }
    }

    fn reset(&mut self, u: &UtilityParams) {
        let (g, w, dc) = Self::targets(u);
        self.gain = [Ramp::at(g[0]), Ramp::at(g[1])];
        self.width.jump(w);
        self.dc.jump(dc);
        self.dz = [[0.0; 2]; 2];
    }

    fn clear(&mut self) {
        self.dz = [[0.0; 2]; 2];
    }

    fn process(&mut self, u: &UtilityParams, io: &mut Io) -> f32 {
        let (ramp, rate) = (io.ramp, io.rate);
        let (g, w, dc) = Self::targets(u);
        self.gain[0].set(g[0], ramp);
        self.gain[1].set(g[1], ramp);
        self.width.set(w, ramp);
        self.dc.set(dc, ramp);
        let r = 1.0 - 2.0 * std::f64::consts::PI * 5.0 / rate;
        let filter = self.dc.cur > 0.0 || self.dc.moving();
        for f in io.buf.as_chunks_mut::<CH>().0 {
            let width = self.width.next();
            let (mut l, mut rr) = (f[0], f[1]);
            if width != 1.0 {
                let m = 0.5 * (l + rr);
                let s = 0.5 * (l - rr) * width;
                l = m + s;
                rr = m - s;
            }
            if filter {
                let d = self.dc.next();
                for (c, x) in [&mut l, &mut rr].into_iter().enumerate() {
                    let z = &mut self.dz[c];
                    let y = *x as f64 - z[0] + r * z[1];
                    z[0] = *x as f64;
                    z[1] = y;
                    *x += (y as f32 - *x) * d;
                }
            }
            f[0] = l * self.gain[0].next();
            f[1] = rr * self.gain[1].next();
        }
        0.0
    }
}
