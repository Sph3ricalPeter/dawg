//! Filter: one low pass, high pass, band pass or notch, made for sweeps.
//!
//! A state-variable filter (the trapezoidal form by Andrew Simper of
//! Cytomic), which stays stable however fast its cutoff moves. The cutoff
//! and resonance glide in pitch, so a sweep sounds even, and everything is
//! worked out on the audio thread: at most one `tan` and a couple of `exp2`
//! every [`SEG`] frames, straight lines in between, and nothing at all while
//! the settings hold still.

use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use super::{field, Choice, Field, Fx, Io, Ramp, Scale, Unit, CH};

pub const MIN_CUTOFF_HZ: f32 = 20.0;
pub const MAX_CUTOFF_HZ: f32 = 20_000.0;
/// Resonance as Q: 0.71 has no peak, 12 peaks at about 22 dB.
pub const MIN_Q: f32 = 0.5;
pub const MAX_Q: f32 = 12.0;

/// Frames between two workings-out of the coefficients while they move.
const SEG: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterType {
    LowPass,
    HighPass,
    BandPass,
    Notch,
}

const TYPES: [FilterType; 4] = [
    FilterType::LowPass,
    FilterType::HighPass,
    FilterType::BandPass,
    FilterType::Notch,
];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FilterParams {
    #[serde(rename = "type")]
    pub shape: FilterType,
    /// 20 to 20000. A low pass at the top and a high pass at the bottom
    /// change nothing.
    pub cutoff_hz: f32,
    /// Resonance, 0.5 to 12; shown as 0 to 100%.
    pub q: f32,
    /// dB per octave, 12 or 24.
    pub slope: u8,
}

impl Default for FilterParams {
    fn default() -> Self {
        Self {
            shape: FilterType::LowPass,
            cutoff_hz: MAX_CUTOFF_HZ,
            q: FRAC_1_SQRT_2,
            slope: 12,
        }
    }
}

/// How far up its knob a resonance of `q` is, 0 to 1: even steps in dB of
/// peak.
pub fn resonance_share(q: f32) -> f32 {
    (q / MIN_Q).ln() / (MAX_Q / MIN_Q).ln()
}

/// Whether a filter with its cutoff at `hz` lets everything through: a pass
/// at the end of its travel.
fn is_open(shape: FilterType, hz: f32) -> bool {
    match shape {
        FilterType::LowPass => hz >= MAX_CUTOFF_HZ,
        FilterType::HighPass => hz <= MIN_CUTOFF_HZ,
        FilterType::BandPass | FilterType::Notch => false,
    }
}

fn wet_of(shape: FilterType, hz: f32) -> f32 {
    if is_open(shape, hz) {
        0.0
    } else {
        1.0
    }
}

/// Each stage's damping (1/Q). At 24 dB the two stages are a Butterworth
/// pair, flat at the default, sharing the resonance evenly: their Qs
/// multiply to `q`, so the cutoff is as loud as at 12 dB.
fn damping(q: f64, steep: bool) -> [f64; 2] {
    if steep {
        let s = (q * std::f64::consts::SQRT_2).sqrt();
        [1.0 / (0.541_196_1 * s), 1.0 / (1.306_562_96 * s)]
    } else {
        [1.0 / q; 2]
    }
}

/// Where the gliding settings are at one instant.
#[derive(Clone, Copy, PartialEq)]
struct Point {
    /// The cutoff as the filter takes it: tan(pi f / rate).
    g: f64,
    q: f64,
}

impl Point {
    fn new(oct: f32, q_oct: f32, rate: f64) -> Point {
        // Clear of Nyquist, as the EQ's corners are.
        let hz = (oct as f64).exp2().min(rate * 0.49);
        Point {
            g: (PI * hz / rate).tan(),
            q: (q_oct as f64).exp2(),
        }
    }
}

/// One stage's coefficients.
#[derive(Clone, Copy)]
struct Coefs {
    k: f64,
    a1: f64,
    a2: f64,
    a3: f64,
}

impl Coefs {
    #[inline]
    fn new(g: f64, k: f64) -> Coefs {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Coefs {
            k,
            a1,
            a2,
            a3: g * a2,
        }
    }

    /// One sample through the stage; `z` is its two integrators.
    #[inline]
    fn tick(&self, shape: FilterType, x: f64, z: &mut [f64; 2]) -> f64 {
        let v3 = x - z[1];
        let v1 = self.a1 * z[0] + self.a2 * v3;
        let v2 = z[1] + self.a2 * z[0] + self.a3 * v3;
        z[0] = 2.0 * v1 - z[0];
        z[1] = 2.0 * v2 - z[1];
        match shape {
            FilterType::LowPass => v2,
            FilterType::HighPass => x - self.k * v1 - v2,
            // Level with the input at the cutoff, whatever the resonance.
            FilterType::BandPass => self.k * v1,
            FilterType::Notch => x - self.k * v1,
        }
    }
}

/// A filter of one type and slope, and what it remembers.
#[derive(Clone, Copy)]
struct Voice {
    shape: FilterType,
    steep: bool,
    /// How much of it is heard: none once fully open, when the sound goes
    /// through untouched.
    wet: Ramp,
    /// The integrators per stage and side.
    z: [[[f64; 2]; 2]; 2],
}

impl Voice {
    fn of(p: &FilterParams) -> Voice {
        Voice {
            shape: p.shape,
            steep: is_steep(p),
            wet: Ramp::at(wet_of(p.shape, p.cutoff_hz)),
            z: [[[0.0; 2]; 2]; 2],
        }
    }

    /// Filters `buf` while the settings go from `a` to `b` in a straight
    /// line over `whole` frames, `done` of them already past.
    fn run(&mut self, buf: &mut [f32], a: &Point, b: &Point, done: usize, whole: usize) {
        let shape = self.shape;
        let stages = if self.steep { 2 } else { 1 };
        let (k0, k1) = (damping(a.q, self.steep), damping(b.q, self.steep));
        let still = a == b;
        let mut co = [Coefs::new(b.g, k1[0]), Coefs::new(b.g, k1[1])];
        let frames = buf.as_chunks_mut::<CH>().0;
        let step = 1.0 / whole.max(1) as f64;
        for (i, f) in frames.iter_mut().enumerate() {
            if !still {
                let t = (done + i + 1) as f64 * step;
                let g = a.g + (b.g - a.g) * t;
                for s in 0..stages {
                    co[s] = Coefs::new(g, k0[s] + (k1[s] - k0[s]) * t);
                }
            }
            let w = self.wet.next() as f64;
            for (c, x) in f.iter_mut().enumerate() {
                let dry = *x as f64;
                let mut y = dry;
                for (co, z) in co.iter().zip(&mut self.z).take(stages) {
                    y = co.tick(shape, y, &mut z[c]);
                }
                *x = (dry + (y - dry) * w) as f32;
            }
        }
        // Don't let silence decay into numbers too small to be fast.
        for v in self.z.as_flattened_mut().as_flattened_mut() {
            if v.abs() < 1e-30 {
                *v = 0.0;
            }
        }
    }
}

fn is_steep(p: &FilterParams) -> bool {
    p.slope > 18
}

pub struct FilterFx {
    rate: f64,
    /// Cutoff and resonance as log2, on their way to their settings.
    oct: Ramp,
    q_oct: Ramp,
    /// The segment being played while they move: from `was` to `at`, over
    /// `seg` frames, `seg_done` of them played. A block may end inside one,
    /// so where blocks are cut never changes the sound.
    was: Point,
    at: Point,
    seg: usize,
    seg_done: usize,
    voice: Voice,
    /// The filter from before a change of type or slope, while it fades
    /// out.
    from: Voice,
    fade_left: u32,
}

impl Fx for FilterFx {
    type Params = FilterParams;
    const NAME: &'static str = "Filter";
    const ABOUT: &'static str = "a low pass, high pass, band pass or notch for sweeps; a low \
        pass at 20000 Hz and a high pass at 20 Hz are fully open and change nothing; q is the \
        resonance (0.71 has no peak)";
    const ICON: &'static str = "eq";
    const FIELDS: &'static [Field<FilterParams>] = &[
        Field {
            name: "Type",
            key: "type",
            unit: Unit::Choice(&[
                Choice::new("\"low_pass\"", "Low pass"),
                Choice::new("\"high_pass\"", "High pass"),
                Choice::new("\"band_pass\"", "Band pass"),
                Choice::new("\"notch\"", "Notch"),
            ]),
            min: 0.0,
            max: 3.0,
            get: |p| p.shape as u8 as f32,
            set: |p, v| p.shape = TYPES[(v.round().max(0.0) as usize).min(3)],
            scale: Scale::Stepped,
            automatable: true,
        },
        field!(
            FilterParams,
            "Cutoff",
            "cutoffHz",
            cutoff_hz,
            Hz,
            MIN_CUTOFF_HZ,
            MAX_CUTOFF_HZ
        )
        .log(),
        field!(FilterParams, "Resonance", "q", q, Resonance, MIN_Q, MAX_Q).log(),
        Field {
            name: "Slope",
            key: "slope",
            unit: Unit::Choice(&[
                Choice::new("12", "12 dB/oct"),
                Choice::new("24", "24 dB/oct"),
            ]),
            min: 0.0,
            max: 1.0,
            get: |p| if is_steep(p) { 1.0 } else { 0.0 },
            set: |p, v| p.slope = if v >= 0.5 { 24 } else { 12 },
            scale: Scale::Stepped,
            automatable: true,
        },
    ];

    fn active(p: &FilterParams) -> bool {
        !is_open(p.shape, p.cutoff_hz)
    }

    fn new(rate: u32) -> Self {
        let p = FilterParams::default();
        let (oct, q_oct) = (p.cutoff_hz.log2(), p.q.log2());
        Self {
            rate: rate as f64,
            oct: Ramp::at(oct),
            q_oct: Ramp::at(q_oct),
            was: Point::new(oct, q_oct, rate as f64),
            at: Point::new(oct, q_oct, rate as f64),
            seg: 0,
            seg_done: 0,
            voice: Voice::of(&p),
            from: Voice::of(&p),
            fade_left: 0,
        }
    }

    fn reset(&mut self, p: &FilterParams) {
        self.oct.jump(p.cutoff_hz.log2());
        self.q_oct.jump(p.q.log2());
        self.at = Point::new(self.oct.cur, self.q_oct.cur, self.rate);
        self.seg = 0;
        self.seg_done = 0;
        self.voice = Voice::of(p);
        self.fade_left = 0;
    }

    fn clear(&mut self) {
        self.voice.z = [[[0.0; 2]; 2]; 2];
        self.fade_left = 0;
    }

    fn process(&mut self, p: &FilterParams, io: &mut Io) -> f32 {
        self.oct.set(p.cutoff_hz.log2(), io.ramp);
        self.q_oct.set(p.q.log2(), io.ramp);
        if io.ramp == 0 {
            self.at = Point::new(self.oct.cur, self.q_oct.cur, self.rate);
            self.seg_done = self.seg;
        }
        let whole = io.fade.max(1);
        let next = Voice::of(p);
        // A change mid-crossfade waits for it to finish.
        if self.fade_left == 0 && (next.shape, next.steep) != (self.voice.shape, self.voice.steep) {
            self.from = self.voice;
            self.voice = next;
            // The first stage hears the same input whatever the type, so
            // it carries on; the second starts from silence.
            self.voice.z[0] = self.from.z[0];
            self.fade_left = whole;
        }
        for v in [&mut self.voice, &mut self.from] {
            v.wet.set(wet_of(v.shape, p.cutoff_hz), io.ramp);
        }
        let mut rest = &mut *io.buf;
        while !rest.is_empty() {
            if self.seg_done == self.seg {
                // The next segment: never past where the settings arrive.
                self.was = self.at;
                self.seg_done = 0;
                let left = self.oct.left().max(self.q_oct.left()) as usize;
                self.seg = left.min(SEG);
                for _ in 0..self.seg {
                    self.oct.next();
                    self.q_oct.next();
                }
                if self.seg > 0 {
                    self.at = Point::new(self.oct.cur, self.q_oct.cur, self.rate);
                }
            }
            let frames = rest.len() / CH;
            // Holding still, any length will do.
            let (n, whole_seg) = match self.seg {
                0 => (frames.min(SEG), 1),
                s => (frames.min(s - self.seg_done), s),
            };
            let done = self.seg_done;
            if self.seg > 0 {
                self.seg_done += n;
            }
            let (a, b) = (self.was, self.at);
            let (seg, after) = std::mem::take(&mut rest).split_at_mut(n * CH);
            rest = after;
            if self.fade_left == 0 {
                self.voice.run(seg, &a, &b, done, whole_seg);
                continue;
            }
            let old = &mut io.scratch[..seg.len()];
            old.copy_from_slice(seg);
            self.from.run(old, &a, &b, done, whole_seg);
            self.voice.run(seg, &a, &b, done, whole_seg);
            let frames = seg.as_chunks_mut::<CH>().0;
            for (f, o) in frames.iter_mut().zip(old.as_chunks::<CH>().0) {
                self.fade_left = self.fade_left.saturating_sub(1);
                if self.fade_left == 0 {
                    // Over: the new one as it is, not rounded.
                    break;
                }
                let w = 1.0 - self.fade_left as f32 / whole as f32;
                f[0] = o[0] + (f[0] - o[0]) * w;
                f[1] = o[1] + (f[1] - o[1]) * w;
            }
        }
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eq::{BandKind, Eq, EqBand};

    const RATE: u32 = 48_000;
    const RAMP: u32 = 960;

    fn filter(shape: FilterType, cutoff_hz: f32, q: f32, slope: u8) -> FilterParams {
        FilterParams {
            shape,
            cutoff_hz,
            q,
            slope,
        }
    }

    fn fresh(p: &FilterParams) -> FilterFx {
        let mut fx = FilterFx::new(RATE);
        fx.reset(p);
        fx
    }

    fn run(fx: &mut FilterFx, p: &FilterParams, buf: &mut [f32], ramp: u32) {
        let mut scratch = vec![0.0; 512];
        for block in buf.chunks_mut(512) {
            let mut io = Io {
                buf: block,
                key: None,
                scratch: &mut scratch,
                rate: RATE as f64,
                bpm: 120.0,
                ramp,
                fade: RAMP,
            };
            fx.process(p, &mut io);
        }
    }

    /// White noise, a different one on each side.
    fn noise(frames: usize) -> Vec<f32> {
        let mut x = 7u32;
        (0..frames * 2)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect()
    }

    /// A 100 Hz triangle between -0.5 and 0.5 on both sides: 0.0042 a
    /// frame.
    fn triangle(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let ph = (i % 480) as f32 / 480.0;
                let v = if ph < 0.5 { ph } else { 1.0 - ph } * 2.0 - 0.5;
                [v, v]
            })
            .collect()
    }

    fn peak(buf: &[f32]) -> f32 {
        buf.iter().fold(0.0, |m, x| m.max(x.abs()))
    }

    fn max_step(buf: &[f32]) -> f32 {
        buf.chunks(2)
            .zip(buf.chunks(2).skip(1))
            .fold(0.0, |m, (a, b)| m.max((a[0] - b[0]).abs()))
    }

    /// The same filter made of the EQ's bands.
    fn as_eq(p: &FilterParams) -> Eq {
        let kind = match p.shape {
            FilterType::LowPass => BandKind::HighCut,
            FilterType::HighPass => BandKind::LowCut,
            FilterType::BandPass => BandKind::BandPass,
            FilterType::Notch => BandKind::Notch,
        };
        let stages = if is_steep(p) { 2 } else { 1 };
        let bands: Vec<EqBand> = damping(p.q as f64, is_steep(p))[..stages]
            .iter()
            .map(|k| EqBand {
                kind,
                freq: p.cutoff_hz,
                gain_db: 0.0,
                q: (1.0 / k) as f32,
                slope: 12,
                on: true,
            })
            .collect();
        Eq::new(&bands, false, RATE)
    }

    #[test]
    fn held_still_it_matches_the_eqs_filters() {
        for shape in TYPES {
            for slope in [12, 24] {
                let p = filter(shape, 1000.0, 3.0, slope);
                let mut buf = vec![0.0f32; 4096];
                buf[0] = 1.0;
                run(&mut fresh(&p), &p, &mut buf, RAMP);
                let eq = as_eq(&p);
                let mut z = [[0.0; 2]; 8];
                for (i, f) in buf.chunks(2).enumerate() {
                    let mut y = if i == 0 { 1.0 } else { 0.0 };
                    for (s, z) in eq.sections().iter().zip(&mut z) {
                        if let Some(s) = s {
                            y = s.tick(y, z);
                        }
                    }
                    assert!((f[0] as f64 - y).abs() < 1e-5, "{p:?} at {i}");
                }
            }
        }
    }

    #[test]
    fn both_slopes_peak_alike_and_the_default_does_not() {
        let top = |q, slope| {
            let eq = as_eq(&filter(FilterType::LowPass, 1000.0, q, slope));
            (1..4000).fold(-99.0, |m: f64, i| m.max(eq.response_db(i as f64)))
        };
        for q in [2.0, 5.0, MAX_Q] {
            let (a, b) = (top(q, 12), top(q, 24));
            assert!((a - b).abs() < 1.5, "q {q}: {a} and {b} dB");
        }
        assert!(top(FRAC_1_SQRT_2, 12) < 0.01);
        assert!(top(FRAC_1_SQRT_2, 24) < 0.01);
        // And the steep one falls twice as fast.
        let fall = |slope| {
            let eq = as_eq(&filter(FilterType::LowPass, 200.0, FRAC_1_SQRT_2, slope));
            eq.response_db(800.0) - eq.response_db(1600.0)
        };
        assert!((fall(12) - 12.0).abs() < 0.5, "{}", fall(12));
        assert!((fall(24) - 24.0).abs() < 1.0, "{}", fall(24));
    }

    #[test]
    fn stays_bounded_at_full_resonance_through_fast_sweeps() {
        for shape in TYPES {
            for slope in [12, 24] {
                // From one end to the other every 256 frames, gliding and
                // jumping.
                for ramp in [256, 0] {
                    let mut p = filter(shape, 20.0, MAX_Q, slope);
                    let mut fx = fresh(&p);
                    let mut buf = noise(RATE as usize);
                    for (i, block) in buf.chunks_mut(512).enumerate() {
                        p.cutoff_hz = if i % 2 == 0 { 20_000.0 } else { 20.0 };
                        run(&mut fx, &p, block, ramp);
                    }
                    assert!(buf.iter().all(|x| x.is_finite()));
                    assert!(peak(&buf) < 30.0, "{p:?} {ramp}: {}", peak(&buf));
                    // With nothing coming in it dies away: no
                    // self-oscillation.
                    p.cutoff_hz = 1000.0;
                    let mut quiet = vec![0.0f32; RATE as usize * 2];
                    run(&mut fx, &p, &mut quiet, ramp);
                    assert!(peak(&quiet[RATE as usize..]) < 1e-6, "{p:?}");
                }
            }
        }
    }

    #[test]
    fn fully_open_passes_the_sound_untouched() {
        for (shape, hz) in [
            (FilterType::LowPass, MAX_CUTOFF_HZ),
            (FilterType::HighPass, MIN_CUTOFF_HZ),
        ] {
            for slope in [12, 24] {
                let open = filter(shape, hz, MAX_Q, slope);
                assert!(!FilterFx::active(&open));
                let dry = noise(4800);
                let mut buf = dry.clone();
                run(&mut fresh(&open), &open, &mut buf, RAMP);
                assert_eq!(buf, dry);
                // Swept open from halfway, it ends up untouched too.
                let half = filter(shape, 1000.0, MAX_Q, slope);
                assert!(FilterFx::active(&half));
                let mut fx = fresh(&half);
                let mut buf = dry.clone();
                run(&mut fx, &open, &mut buf, RAMP);
                assert_eq!(buf[RAMP as usize * 2..], dry[RAMP as usize * 2..]);
            }
        }
        assert!(FilterFx::active(&filter(
            FilterType::BandPass,
            MAX_CUTOFF_HZ,
            1.0,
            12
        )));
    }

    #[test]
    fn a_cutoff_jump_glides_without_a_step() {
        for slope in [12, 24] {
            let sweep = |ramp| {
                let mut p = filter(FilterType::LowPass, 20_000.0, FRAC_1_SQRT_2, slope);
                let mut fx = fresh(&p);
                let mut buf = triangle(9600);
                for (i, block) in buf.chunks_mut(2400).enumerate() {
                    p.cutoff_hz = [20_000.0, 60.0, 20_000.0, 300.0][i % 4];
                    run(&mut fx, &p, block, ramp);
                }
                max_step(&buf)
            };
            // The triangle's own slope is 0.0042 a frame, and opening up
            // catches up with it faster than that; jumping would step.
            assert!(sweep(RAMP) < 0.015, "{slope}: {}", sweep(RAMP));
            assert!(sweep(0) > 0.05, "{slope}: {}", sweep(0));
            // A high pass opening on the same sound.
            let mut p = filter(FilterType::HighPass, 5000.0, FRAC_1_SQRT_2, slope);
            let mut fx = fresh(&p);
            let mut buf = triangle(4800);
            run(&mut fx, &p, &mut buf[..4800], RAMP);
            p.cutoff_hz = 20.0;
            run(&mut fx, &p, &mut buf[4800..], RAMP);
            // Past the sound's own start, which isn't at zero.
            let rest = max_step(&buf[2000..]);
            assert!(rest < 0.015, "{slope}: {rest}");
        }
    }

    #[test]
    fn a_change_of_type_or_slope_crossfades() {
        let low = filter(FilterType::LowPass, 300.0, 2.0, 12);
        let turned = [
            filter(FilterType::HighPass, 300.0, 2.0, 12),
            filter(FilterType::HighPass, 300.0, 2.0, 24),
            filter(FilterType::LowPass, 300.0, 2.0, 24),
            filter(FilterType::Notch, 300.0, 2.0, 12),
            filter(FilterType::BandPass, 300.0, 2.0, 24),
        ];
        for next in turned {
            let render = |a: &FilterParams, b: &FilterParams| {
                let mut buf = triangle(9600);
                let mut fx = fresh(a);
                run(&mut fx, a, &mut buf[..9600], RAMP);
                run(&mut fx, b, &mut buf[9600..], RAMP);
                buf.split_off(9600)
            };
            let was = render(&low, &low);
            let is = render(&next, &next);
            let out = render(&low, &next);
            // Starts on the old filter and ends on the new one.
            assert!((out[0] - was[0]).abs() < 0.01, "{next:?}");
            let done = RAMP as usize * 2 * 2;
            let off = out[done..]
                .iter()
                .zip(&is[done..])
                .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(off < 1e-3, "{next:?}: {off}");
            assert!(max_step(&out) < 0.02, "{next:?}: {}", max_step(&out));
        }
    }

    #[test]
    fn settings_clamp_and_read_as_they_are_stored() {
        let p: FilterParams =
            serde_json::from_str(r#"{"type":"notch","cutoffHz":5,"q":99,"slope":24}"#).unwrap();
        let p = FilterFx::clamp(&p);
        assert_eq!(p, filter(FilterType::Notch, 20.0, MAX_Q, 24));
        // An odd slope lands on the nearest one.
        assert_eq!(FilterFx::clamp(&FilterParams { slope: 13, ..p }).slope, 12);
        for (i, shape) in TYPES.into_iter().enumerate() {
            assert_eq!(shape as usize, i);
        }
        assert_eq!(resonance_share(MIN_Q), 0.0);
        assert_eq!(resonance_share(MAX_Q), 1.0);
    }
}
