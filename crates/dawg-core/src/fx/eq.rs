//! EQ: up to [`MAX_BANDS`] bells, shelves and cuts. The biquads are in
//! `crate::eq`; this is the device around them.

use serde::{Deserialize, Serialize};

use super::{Field, Fx, Io, CH};
use crate::eq::{Biquad, Eq, EqBand, MAX_BANDS, MAX_SECTIONS};

/// An EQ's settings: its bands.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqParams {
    pub bands: Vec<EqBand>,
    /// The bands' filters at the device's rate, worked out by
    /// [`Fx::prepare`].
    #[serde(skip)]
    filters: Eq,
}

impl PartialEq for EqParams {
    fn eq(&self, other: &Self) -> bool {
        self.bands == other.bands
    }
}

impl EqParams {
    pub fn new(bands: &[EqBand]) -> EqParams {
        EqParams {
            bands: bands.to_vec(),
            filters: Eq::default(),
        }
    }

    /// The bands' filters, once the params are on a device.
    pub fn filters(&self) -> &Eq {
        &self.filters
    }
}

type Sections = [Option<Biquad>; MAX_SECTIONS];
type Filter = [[[f64; 2]; 2]; MAX_SECTIONS];

/// The filters as heard and their state, and while it crossfades after a
/// change, the old ones.
pub struct EqFx {
    eq: Box<Sections>,
    eq_len: usize,
    z: Box<Filter>,
    from: Box<Sections>,
    from_len: usize,
    zf: Box<Filter>,
    fade_left: u32,
}

impl EqFx {
    fn set_eq(&mut self, sections: &[Option<Biquad>]) {
        let n = sections.len().min(MAX_SECTIONS);
        self.eq[..n].copy_from_slice(&sections[..n]);
        self.eq_len = n;
    }

    fn same_eq(&self, sections: &[Option<Biquad>]) -> bool {
        self.eq[..self.eq_len] == *sections
    }

    /// Hears `sections` from now on, crossfading from the current ones.
    fn fade_eq(&mut self, sections: &[Option<Biquad>], frames: u32) {
        self.from_len = self.eq_len;
        self.from[..self.eq_len].copy_from_slice(&self.eq[..self.eq_len]);
        *self.zf = *self.z;
        // A section new to its slot starts from silence; one that changed
        // carries on from the old one's state.
        for (slot, sec) in sections.iter().enumerate() {
            if sec.is_some() && (slot >= self.eq_len || self.eq[slot].is_none()) {
                self.z[slot] = [[0.0; 2]; 2];
            }
        }
        self.set_eq(sections);
        self.fade_left = frames;
    }
}

impl Fx for EqFx {
    type Params = EqParams;
    const NAME: &'static str = "EQ";
    const ABOUT: &'static str = "shapes the tone with bells, shelves and cuts";
    const ICON: &'static str = "eq";
    const FIELDS: &'static [Field<EqParams>] = &[];

    fn clamp(p: &EqParams) -> EqParams {
        EqParams {
            bands: p
                .bands
                .iter()
                .take(MAX_BANDS)
                .map(|b| b.clamped())
                .collect(),
            filters: Eq::default(),
        }
    }

    fn prepare(p: &mut EqParams, rate: u32) {
        p.filters = Eq::new(&p.bands, false, rate);
    }

    fn active(p: &EqParams) -> bool {
        p.filters.active()
    }

    fn new(_rate: u32) -> Self {
        Self {
            eq: Box::new([None; MAX_SECTIONS]),
            eq_len: 0,
            z: Box::new([[[0.0; 2]; 2]; MAX_SECTIONS]),
            from: Box::new([None; MAX_SECTIONS]),
            from_len: 0,
            zf: Box::new([[[0.0; 2]; 2]; MAX_SECTIONS]),
            fade_left: 0,
        }
    }

    fn reset(&mut self, p: &EqParams) {
        self.set_eq(p.filters.sections());
        self.clear();
    }

    fn clear(&mut self) {
        *self.z = [[[0.0; 2]; 2]; MAX_SECTIONS];
        self.fade_left = 0;
    }

    fn process(&mut self, p: &EqParams, io: &mut Io) -> f32 {
        let sections = p.filters.sections();
        let sections = &sections[..sections.len().min(MAX_SECTIONS)];
        let fade = io.fade;
        let buf = &mut *io.buf;
        if self.fade_left == 0 && !self.same_eq(sections) {
            // A change mid-crossfade waits for it to finish.
            self.fade_eq(sections, fade);
        }
        if self.fade_left > 0 {
            let alt = &mut io.scratch[..buf.len()];
            alt.copy_from_slice(buf);
            run_eq(&self.from[..self.from_len], &mut self.zf, alt);
            run_eq(&self.eq[..self.eq_len], &mut self.z, buf);
            let whole = fade as f32;
            let fs = buf.as_chunks_mut::<CH>().0;
            for (f, o) in fs.iter_mut().zip(alt.as_chunks::<CH>().0) {
                if self.fade_left == 0 {
                    break;
                }
                self.fade_left -= 1;
                let w = 1.0 - self.fade_left as f32 / whole;
                f[0] = o[0] + (f[0] - o[0]) * w;
                f[1] = o[1] + (f[1] - o[1]) * w;
            }
        } else {
            run_eq(&self.eq[..self.eq_len], &mut self.z, buf);
        }
        0.0
    }
}

/// Runs `buf` (interleaved stereo) through `sections` with state `z`.
#[inline]
fn run_eq(sections: &[Option<Biquad>], z: &mut Filter, buf: &mut [f32]) {
    for (slot, sec) in sections.iter().enumerate() {
        let Some(sec) = sec else { continue };
        let z = &mut z[slot];
        for f in buf.as_chunks_mut::<CH>().0 {
            f[0] = sec.tick(f[0] as f64, &mut z[0]) as f32;
            f[1] = sec.tick(f[1] as f64, &mut z[1]) as f32;
        }
    }
}
