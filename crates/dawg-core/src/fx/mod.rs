//! Effects: what a device does to the sound.
//!
//! Each effect is one file here: its settings (a plain serde struct in real
//! units), a table of those settings ([`Field`]) and the processor that
//! runs them ([`Fx`]). Listing it in `device.rs`'s `devices!` is all the
//! engine needs: the chain, the project file, commands, history and the
//! agent's tool docs pick it up from there. The UI's half is one file in
//! `src/devices`.
//!
//! A processor allocates everything it will ever need in [`Fx::new`], off
//! the audio thread; [`Fx::process`] never allocates, locks or blocks.

use serde::{de::DeserializeOwned, Serialize};

pub mod compressor;
pub mod delay;
pub mod eq;
pub mod filter;
pub mod limiter;
pub mod reverb;
pub mod utility;

/// Samples per frame: effects run on interleaved stereo.
pub const CH: usize = 2;

/// A value that follows its target in a straight line over a set number of
/// frames, then sits on it exactly.
#[derive(Clone, Copy, Debug)]
pub struct Ramp {
    pub cur: f32,
    pub target: f32,
    step: f32,
    left: u32,
}

impl Ramp {
    pub const fn at(v: f32) -> Self {
        Self {
            cur: v,
            target: v,
            step: 0.0,
            left: 0,
        }
    }

    /// Heads for `target` over `frames` from where it is now.
    #[inline]
    pub fn set(&mut self, target: f32, frames: u32) {
        if target == self.target {
            return;
        }
        self.target = target;
        if frames == 0 {
            self.jump(target);
            return;
        }
        self.step = (target - self.cur) / frames as f32;
        self.left = frames;
    }

    #[inline]
    pub fn jump(&mut self, v: f32) {
        *self = Self::at(v);
    }

    #[inline]
    pub fn moving(&self) -> bool {
        self.left > 0
    }

    /// Frames until it arrives.
    #[inline]
    pub fn left(&self) -> u32 {
        self.left
    }

    /// The value for the next frame.
    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.cur = if self.left == 0 {
                self.target
            } else {
                self.cur + self.step
            };
        }
        self.cur
    }
}

/// Linear gain of `db`, cheaply.
#[inline]
pub fn db_gain(db: f32) -> f32 {
    (db * (std::f32::consts::LN_10 / 20.0)).exp()
}

/// One block for an effect to work on.
pub struct Io<'a> {
    /// Interleaved stereo, processed in place.
    pub buf: &'a mut [f32],
    /// The sidechain channel's output, as long as `buf`, when the device
    /// listens to one ("Input from"). Never heard, only measured.
    pub key: Option<&'a [f32]>,
    /// Workspace at least as long as `buf`; its contents don't last.
    pub scratch: &'a mut [f32],
    /// Sample rate, Hz.
    pub rate: f64,
    /// The project's tempo, for effects that follow it.
    pub bpm: f64,
    /// Frames a changed setting takes to arrive; 0 jumps straight to it.
    pub ramp: u32,
    /// Frames a crossfade between two versions of the effect takes.
    pub fade: u32,
}

/// How a setting reads in the history and the tool docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// A level, signed: "+3.0 dB".
    Db,
    /// A span of decibels: "6 dB".
    DbSpan,
    Ms,
    Seconds,
    Hz,
    /// 0 to 1 shown as 0 to 100%.
    Percent,
    /// "4:1"
    Ratio,
    /// A plain number.
    Number,
    /// A filter's Q, shown as 0 to 100% of its travel.
    Resonance,
    /// On or off.
    Flag,
    /// One of a few named values; the field's number is its place here.
    Choice(&'static [Choice]),
    /// Left to right, -1 to 1.
    Pan,
}

/// How a control's travel, 0 to 1 as its knob turns, maps to its value.
/// Knobs and automation curves both go by this: see
/// [`crate::device::FieldInfo::value`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    /// `min + (max - min) t`
    Linear,
    /// `min (max / min)^t`: even steps in pitch, or in ratio.
    Log,
    /// Values switched between: a flag is on above 0.5, a choice of N has N
    /// equal bands.
    Stepped,
    /// A level in dB: silence at 0, 0 dB at 0.75 and `max` at 1. Below 0 dB
    /// the gain is `(t / 0.75)^2`; above it the dB rise in a straight line.
    /// The volume and send knobs' own law.
    Volume,
}

impl Unit {
    /// Whether it is switched rather than turned: a flag or a choice.
    pub fn switched(self) -> bool {
        matches!(self, Unit::Flag | Unit::Choice(_))
    }
}

/// One value of a [`Unit::Choice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    /// As the params' JSON has it: `"low_pass"`, quotes included, or `12`.
    pub json: &'static str,
    /// As the UI names it: "Low pass".
    pub name: &'static str,
}

impl Choice {
    pub const fn new(json: &'static str, name: &'static str) -> Self {
        Self { json, name }
    }
}

/// One setting of an effect: its name, range and how to reach it in the
/// params struct. The table drives clamping, history lines and tool docs.
pub struct Field<P> {
    /// As the UI names it: "Threshold".
    pub name: &'static str,
    /// Its key in the params' JSON: "thresholdDb".
    pub key: &'static str,
    pub unit: Unit,
    pub min: f32,
    pub max: f32,
    pub get: fn(&P) -> f32,
    pub set: fn(&mut P, f32),
    /// Its knob's travel.
    pub scale: Scale,
    /// Whether an automation curve can drive it.
    pub automatable: bool,
}

impl<P> Field<P> {
    /// The same field on a logarithmic knob.
    pub const fn log(self) -> Self {
        Field {
            scale: Scale::Log,
            ..self
        }
    }

    /// The same field, out of automation's reach.
    pub const fn fixed(self) -> Self {
        Field {
            automatable: false,
            ..self
        }
    }
}

/// A numeric [`Field`]: `field!(Params, "Name", "jsonKey", member, Unit, min, max)`,
/// on a linear knob unless `.log()`.
macro_rules! field {
    ($P:ty, $name:literal, $key:literal, $m:ident, $unit:ident, $min:expr, $max:expr) => {
        $crate::fx::Field::<$P> {
            name: $name,
            key: $key,
            unit: $crate::fx::Unit::$unit,
            min: $min,
            max: $max,
            get: |p| p.$m,
            set: |p, v| p.$m = v,
            scale: $crate::fx::Scale::Linear,
            automatable: true,
        }
    };
}

/// An on/off [`Field`]: `flag!(Params, "Name", "jsonKey", member)`.
macro_rules! flag {
    ($P:ty, $name:literal, $key:literal, $m:ident) => {
        $crate::fx::Field::<$P> {
            name: $name,
            key: $key,
            unit: $crate::fx::Unit::Flag,
            min: 0.0,
            max: 1.0,
            get: |p| if p.$m { 1.0 } else { 0.0 },
            set: |p, v| p.$m = v != 0.0,
            scale: $crate::fx::Scale::Stepped,
            automatable: true,
        }
    };
}
pub(crate) use {field, flag};

/// An effect: its settings and the processor that runs them.
pub trait Fx: Send + Sized + 'static {
    /// The settings, in real units, as the project file and the UI see
    /// them. `#[serde(rename_all = "camelCase", default)]`.
    type Params: Clone + PartialEq + Default + std::fmt::Debug + Serialize + DeserializeOwned;

    /// "Limiter"
    const NAME: &'static str;
    /// One line for the tool docs on what it is for.
    const ABOUT: &'static str;
    /// The history's icon for its changes.
    const ICON: &'static str = "edit";
    /// Whether it has a second input ("Input from": a sidechain).
    const SIDECHAIN: bool = false;
    /// The numeric, on/off and choice settings.
    const FIELDS: &'static [Field<Self::Params>];

    /// The settings with every value in range. By default, each field
    /// clamped to its range, and a value that isn't a number back at its
    /// default.
    fn clamp(p: &Self::Params) -> Self::Params {
        let d = Self::Params::default();
        let mut out = p.clone();
        for f in Self::FIELDS {
            let v = (f.get)(p);
            let v = if v.is_finite() { v } else { (f.get)(&d) };
            (f.set)(&mut out, v.clamp(f.min, f.max));
        }
        out
    }

    /// Works out whatever the processor needs from the settings (filter
    /// coefficients, say) off the audio thread, into the params themselves.
    fn prepare(_p: &mut Self::Params, _rate: u32) {}

    /// Whether these settings change the sound at all. A device that
    /// doesn't is skipped.
    fn active(_p: &Self::Params) -> bool {
        true
    }

    /// Seconds it rings on after its input stops: playback and export run
    /// that much past the last clip.
    fn tail(_p: &Self::Params, _bpm: f64) -> f64 {
        0.0
    }

    /// A processor for `rate` Hz, with all the memory it will ever need.
    fn new(rate: u32) -> Self;

    /// Starts from silence at these settings.
    fn reset(&mut self, p: &Self::Params);

    /// Forgets what it has heard (a jump in the timeline), keeping its
    /// settings.
    fn clear(&mut self);

    /// Processes `io.buf` in place. Returns the most gain reduction it
    /// applied, in dB (0 or below), for the device's meter.
    fn process(&mut self, p: &Self::Params, io: &mut Io) -> f32;
}

/// A one-pole low pass coefficient for `hz` at `rate`: `y += a * (x - y)`.
#[inline]
pub fn one_pole(hz: f64, rate: f64) -> f32 {
    (1.0 - (-2.0 * std::f64::consts::PI * hz / rate).exp()).clamp(0.0, 1.0) as f32
}
