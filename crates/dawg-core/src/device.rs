//! Devices: the processors in a channel's chain, in signal order.
//!
//! Every channel (and the master) owns an ordered chain. A device is plain
//! data, its parameters in real units, so the UI, the CLI and agents read
//! and edit it the same way.
//!
//! What a device does is an effect in [`crate::fx`], one file each. The
//! `devices!` list below is the only place the engine names them: add a
//! line there and the kind, its settings, the project file format, the
//! commands and the tool docs all follow.
//!
//! A device carries its running effect (filter memory, a compressor's
//! envelope, a reverb's tail), made with the device off the audio thread
//! and shared by its clones, so each new snapshot of the project carries
//! the sound on. Two renderers must not play the same device at once: an
//! offline render takes [`crate::Project::detached`] first.

use std::sync::{Arc, Mutex, TryLockError};

use serde::{Deserialize, Serialize};

use crate::eq::{Eq, EqBand};
use crate::fx::compressor::CompFx;
use crate::fx::delay::DelayFx;
use crate::fx::eq::{EqFx, EqParams};
use crate::fx::filter::FilterFx;
use crate::fx::limiter::LimiterFx;
use crate::fx::reverb::ReverbFx;
use crate::fx::utility::UtilFx;
use crate::fx::{Field, Fx, Io, Scale, Unit};

pub use crate::fx::compressor::CompParams;
pub use crate::fx::delay::DelayParams;
pub use crate::fx::filter::{FilterParams, FilterType};
pub use crate::fx::limiter::LimiterParams;
pub use crate::fx::reverb::ReverbParams;
pub use crate::fx::utility::UtilityParams;

/// Most devices one chain holds; later ones are kept but not heard.
pub const MAX_DEVICES: usize = 16;

/// A running effect of any kind, as the renderer drives it.
pub trait Effect: Send {
    /// Starts from silence at these settings.
    fn reset(&mut self, params: &DeviceParams);
    /// Forgets what it has heard, keeping its settings.
    fn clear(&mut self);
    /// Processes a block; returns its most gain reduction in dB (0 or
    /// below).
    fn process(&mut self, params: &DeviceParams, io: &mut Io) -> f32;
}

/// One control: a setting of a device kind (see [`Field`]) or one of a
/// channel's own ([`crate::automation::VOLUME`] and its neighbours). For
/// docs, history, and mapping a knob's travel to a value and back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldInfo {
    pub name: &'static str,
    pub key: &'static str,
    pub unit: Unit,
    pub min: f32,
    pub max: f32,
    pub scale: Scale,
    /// Whether an automation curve can drive it.
    pub automatable: bool,
}

impl FieldInfo {
    /// The value at `t` of the travel, 0 to 1. For a level it's in dB;
    /// [`FieldInfo::gain`] is the same thing linear. Real-time safe.
    pub fn value(&self, t: f64) -> f32 {
        let t = t.clamp(0.0, 1.0);
        let (min, max) = (self.min as f64, self.max as f64);
        match self.scale {
            // The ends exactly, whatever rounding does in between.
            _ if t == 0.0 => self.min,
            _ if t == 1.0 => self.max,
            Scale::Linear => (min + (max - min) * t) as f32,
            Scale::Log => (min * (max / min).powf(t)) as f32,
            Scale::Stepped if self.unit == Unit::Flag => {
                if t > 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
            Scale::Stepped => (min + (t * (max - min + 1.0)).floor()).min(max) as f32,
            Scale::Volume => (20.0 * self.gain(t).log10()).max(min) as f32,
        }
        .clamp(self.min, self.max)
    }

    /// How far along its travel `v` is, 0 to 1: the middle of its band for
    /// a choice. [`FieldInfo::value`] gives `v` back.
    pub fn travel(&self, v: f32) -> f64 {
        let v = v.clamp(self.min, self.max) as f64;
        let (min, max) = (self.min as f64, self.max as f64);
        let t = match self.scale {
            Scale::Linear => (v - min) / (max - min),
            Scale::Log => (v / min).ln() / (max / min).ln(),
            Scale::Stepped if self.unit == Unit::Flag => {
                if v != 0.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Scale::Stepped => ((v - min).round() + 0.5) / (max - min + 1.0),
            Scale::Volume if v <= min => 0.0,
            Scale::Volume => return self.travel_of_gain(10f64.powf(v / 20.0)),
        };
        t.clamp(0.0, 1.0)
    }

    /// A level's linear gain at `t` of its travel: see [`Scale::Volume`].
    pub fn gain(&self, t: f64) -> f64 {
        if t <= UNITY_TRAVEL {
            (t.max(0.0) / UNITY_TRAVEL).powi(2)
        } else {
            let up = (t.min(1.0) - UNITY_TRAVEL) / (1.0 - UNITY_TRAVEL);
            10f64.powf(self.max as f64 * up / 20.0)
        }
    }

    /// Where a linear gain sits on a level's travel.
    pub fn travel_of_gain(&self, gain: f64) -> f64 {
        if gain <= 1.0 {
            UNITY_TRAVEL * gain.max(0.0).sqrt()
        } else {
            let up = 20.0 * gain.log10() / self.max as f64;
            (UNITY_TRAVEL + (1.0 - UNITY_TRAVEL) * up).min(1.0)
        }
    }

    fn of<P>(f: &Field<P>) -> FieldInfo {
        FieldInfo {
            name: f.name,
            key: f.key,
            unit: f.unit,
            min: f.min,
            max: f.max,
            scale: f.scale,
            automatable: f.automatable,
        }
    }
}

/// Where 0 dB sits on a level's travel.
pub const UNITY_TRAVEL: f64 = 0.75;

/// The device kinds: `Variant: its effect`, in the order menus list them.
/// The variant's snake_case name is the kind's tag in project files.
macro_rules! devices {
    ($($Var:ident: $Fx:ty,)*) => {
        /// The kinds of device, for adding one with its default settings.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum DeviceKind {
            $($Var,)*
        }

        impl DeviceKind {
            /// Every kind, in menu order.
            pub const ALL: &'static [DeviceKind] = &[$(DeviceKind::$Var,)*];

            pub fn name(self) -> &'static str {
                match self {
                    $(DeviceKind::$Var => <$Fx as Fx>::NAME,)*
                }
            }

            /// What it is for, in a line.
            pub fn about(self) -> &'static str {
                match self {
                    $(DeviceKind::$Var => <$Fx as Fx>::ABOUT,)*
                }
            }

            /// The history's icon for its changes.
            pub fn icon(self) -> &'static str {
                match self {
                    $(DeviceKind::$Var => <$Fx as Fx>::ICON,)*
                }
            }

            /// Whether the device has a second input ("Input from").
            pub fn has_sidechain(self) -> bool {
                match self {
                    $(DeviceKind::$Var => <$Fx as Fx>::SIDECHAIN,)*
                }
            }

            /// Its numeric, on/off and choice settings.
            pub fn fields(self) -> Vec<FieldInfo> {
                match self {
                    $(DeviceKind::$Var => <$Fx as Fx>::FIELDS.iter().map(FieldInfo::of).collect(),)*
                }
            }
        }

        /// A device's settings, tagged by kind.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        pub enum DeviceParams {
            $($Var(<$Fx as Fx>::Params),)*
        }

        impl DeviceParams {
            pub fn default_for(kind: DeviceKind) -> Self {
                match kind {
                    $(DeviceKind::$Var => DeviceParams::$Var(Default::default()),)*
                }
            }

            pub fn kind(&self) -> DeviceKind {
                match self {
                    $(DeviceParams::$Var(_) => DeviceKind::$Var,)*
                }
            }

            /// The same settings with every value in range.
            pub fn clamped(&self) -> DeviceParams {
                match self {
                    $(DeviceParams::$Var(p) => DeviceParams::$Var(<$Fx as Fx>::clamp(p)),)*
                }
            }

            /// Whether these settings change the sound at all.
            pub fn active(&self) -> bool {
                match self {
                    $(DeviceParams::$Var(p) => <$Fx as Fx>::active(p),)*
                }
            }

            /// Seconds the device rings on after its input stops.
            pub fn tail(&self, bpm: f64) -> f64 {
                match self {
                    $(DeviceParams::$Var(p) => <$Fx as Fx>::tail(p, bpm),)*
                }
            }

            /// Calls `f` with each setting in the kind's fields that
            /// differs between `self` and `to` (the same kind): its field
            /// and the two values.
            pub fn changes(&self, to: &DeviceParams, f: &mut dyn FnMut(FieldInfo, f32, f32)) {
                match (self, to) {
                    $((DeviceParams::$Var(a), DeviceParams::$Var(b)) => {
                        for fld in <$Fx as Fx>::FIELDS {
                            let (x, y) = ((fld.get)(a), (fld.get)(b));
                            if x != y {
                                f(FieldInfo::of(fld), x, y);
                            }
                        }
                    })*
                    _ => {}
                }
            }

            /// The setting at `field`'s place in the kind's fields.
            /// Real-time safe.
            pub(crate) fn field(&self, field: usize) -> f32 {
                match self {
                    $(DeviceParams::$Var(p) => <$Fx as Fx>::FIELDS.get(field).map_or(0.0, |f| (f.get)(p)),)*
                }
            }

            /// Sets it, as it is: `v` must be in the field's range.
            /// Real-time safe, and only for kinds whose effect needs no
            /// [`Fx::prepare`].
            pub(crate) fn set_field(&mut self, field: usize, v: f32) {
                match self {
                    $(DeviceParams::$Var(p) => {
                        if let Some(f) = <$Fx as Fx>::FIELDS.get(field) {
                            (f.set)(p, v);
                        }
                    })*
                }
            }

            fn prepare(&mut self, rate: u32) {
                match self {
                    $(DeviceParams::$Var(p) => <$Fx as Fx>::prepare(p, rate),)*
                }
            }

            /// A fresh processor for this kind at `rate`.
            fn effect(&self, rate: u32) -> Box<dyn Effect> {
                match self {
                    $(DeviceParams::$Var(_) => Box::new(<$Fx as Fx>::new(rate)),)*
                }
            }
        }

        $(
            impl Effect for $Fx {
                fn reset(&mut self, params: &DeviceParams) {
                    if let DeviceParams::$Var(p) = params {
                        Fx::reset(self, p);
                    }
                }

                fn clear(&mut self) {
                    Fx::clear(self);
                }

                fn process(&mut self, params: &DeviceParams, io: &mut Io) -> f32 {
                    match params {
                        DeviceParams::$Var(p) => Fx::process(self, p, io),
                        _ => 0.0,
                    }
                }
            }
        )*
    };
}

devices! {
    Eq: EqFx,
    Filter: FilterFx,
    Compressor: CompFx,
    Limiter: LimiterFx,
    Reverb: ReverbFx,
    Delay: DelayFx,
    Utility: UtilFx,
}

impl DeviceParams {
    /// An EQ's settings.
    pub fn eq(bands: &[EqBand]) -> DeviceParams {
        DeviceParams::Eq(EqParams::new(bands))
    }
}

/// A device's running effect, shared by the device's clones.
#[derive(Clone)]
struct FxCell(Arc<Mutex<Box<dyn Effect>>>);

impl FxCell {
    fn new(fx: Box<dyn Effect>) -> FxCell {
        FxCell(Arc::new(Mutex::new(fx)))
    }
}

impl std::fmt::Debug for FxCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FxCell")
    }
}

/// One device in a chain.
#[derive(Debug, Clone)]
pub struct Device {
    /// Stable id, unique in the project. A copy under another id is
    /// [`Device::copy`], never a clone with the id changed: clones share
    /// the running effect.
    pub id: u64,
    /// Off devices are bypassed, keeping their settings.
    pub on: bool,
    /// For devices with a second input: the channel it listens to.
    pub sidechain: Option<u64>,
    params: DeviceParams,
    rate: u32,
    fx: FxCell,
}

impl PartialEq for Device {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.on == other.on
            && self.sidechain == other.sidechain
            && self.params == other.params
    }
}

impl Device {
    /// A device of `params` (clamped into range) at `rate` Hz.
    pub fn new(id: u64, params: DeviceParams, rate: u32) -> Device {
        let mut params = params.clamped();
        params.prepare(rate);
        let fx = FxCell::new(params.effect(rate));
        Device {
            id,
            on: true,
            sidechain: None,
            params,
            rate,
            fx,
        }
    }

    /// An EQ device of `bands`.
    pub fn eq(id: u64, bands: &[EqBand], rate: u32) -> Device {
        Device::new(id, DeviceParams::eq(bands), rate)
    }

    pub fn kind(&self) -> DeviceKind {
        self.params.kind()
    }

    pub fn params(&self) -> &DeviceParams {
        &self.params
    }

    /// Replaces the settings; the kind can't change. The running effect
    /// carries on.
    pub fn set_params(&mut self, params: DeviceParams, rate: u32) -> bool {
        if params.kind() != self.kind() {
            return false;
        }
        if rate != self.rate {
            let (on, sc) = (self.on, self.sidechain);
            *self = Device::new(self.id, params, rate);
            self.on = on;
            self.sidechain = sc;
            return true;
        }
        let mut params = params.clamped();
        params.prepare(rate);
        self.params = params;
        true
    }

    /// The same device at another rate, starting from silence.
    pub fn at_rate(&self, rate: u32) -> Device {
        Device {
            id: self.id,
            on: self.on,
            sidechain: self.sidechain,
            ..Device::new(self.id, self.params.clone(), rate)
        }
    }

    /// A copy under another id, with a running effect of its own.
    pub fn copy(&self, id: u64) -> Device {
        Device {
            id,
            ..self.at_rate(self.rate)
        }
    }

    /// The EQ's filters, for EQ devices.
    pub fn eq_filters(&self) -> Option<&Eq> {
        match &self.params {
            DeviceParams::Eq(e) => Some(e.filters()),
            _ => None,
        }
    }

    /// Whether the device changes the sound at all.
    pub fn active(&self) -> bool {
        self.on && self.params.active()
    }

    /// Seconds it rings on after its input stops.
    pub fn tail(&self, bpm: f64) -> f64 {
        if self.active() {
            self.params.tail(bpm)
        } else {
            0.0
        }
    }

    /// Tells this device's running effect from another's: clones of a
    /// device share one.
    pub(crate) fn fx_key(&self) -> usize {
        Arc::as_ptr(&self.fx.0) as *const () as usize
    }

    /// Runs `f` on the running effect. Never blocks: `None` when another
    /// thread is in it (two renderers on one device, which
    /// [`crate::Project::detached`] is there to prevent).
    pub(crate) fn with_fx<R>(
        &self,
        f: impl FnOnce(&mut dyn Effect, &DeviceParams) -> R,
    ) -> Option<R> {
        let mut guard = match self.fx.0.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(f(guard.as_mut(), &self.params))
    }
}

/// A device as the project file and the UI see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceEntry {
    pub id: u64,
    #[serde(default = "yes")]
    pub on: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidechain: Option<u64>,
    #[serde(flatten)]
    pub params: DeviceParams,
}

fn yes() -> bool {
    true
}

impl DeviceEntry {
    pub fn of(d: &Device) -> DeviceEntry {
        DeviceEntry {
            id: d.id,
            on: d.on,
            sidechain: d.sidechain,
            params: d.params.clone(),
        }
    }

    pub fn device(&self, rate: u32) -> Device {
        let mut d = Device::new(self.id, self.params.clone(), rate);
        d.on = self.on;
        d.sidechain = self.sidechain.filter(|_| d.kind().has_sidechain());
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_as_flat_json() {
        let mut d = Device::new(
            7,
            DeviceParams::Compressor(CompParams {
                ratio: 4.0,
                ..CompParams::default()
            }),
            48_000,
        );
        d.sidechain = Some(3);
        let json = serde_json::to_value(DeviceEntry::of(&d)).unwrap();
        assert_eq!(json["kind"], "compressor");
        assert_eq!(json["ratio"], 4.0);
        assert_eq!(json["sidechain"], 3);
        let back: DeviceEntry = serde_json::from_value(json).unwrap();
        assert_eq!(back.device(48_000), d);
    }

    #[test]
    fn params_are_clamped_and_kinds_kept() {
        let mut d = Device::new(1, DeviceParams::default_for(DeviceKind::Utility), 48_000);
        assert!(!d.active());
        let wild = DeviceParams::Utility(UtilityParams {
            width: 9.0,
            gain_db: f32::NAN,
            ..UtilityParams::default()
        });
        assert!(d.set_params(wild, 48_000));
        let DeviceParams::Utility(u) = d.params() else {
            panic!()
        };
        assert_eq!((u.width, u.gain_db), (2.0, 0.0));
        assert!(!d.set_params(DeviceParams::default_for(DeviceKind::Eq), 48_000));
    }

    #[test]
    fn every_kind_round_trips_by_its_tag_and_fields() {
        for &kind in DeviceKind::ALL {
            let d = Device::new(1, DeviceParams::default_for(kind), 48_000);
            let json = serde_json::to_value(DeviceEntry::of(&d)).unwrap();
            let tag = serde_json::to_value(kind).unwrap();
            assert_eq!(json["kind"], tag);
            // Every field is a key of the params' JSON, in range by default.
            for f in kind.fields() {
                let v = &json[f.key];
                if let Unit::Choice(all) = f.unit {
                    let v = v.to_string();
                    assert!(all.iter().any(|c| c.json == v), "{}: {v}", f.key);
                    assert_eq!((f.min, f.max), (0.0, all.len() as f32 - 1.0));
                    continue;
                }
                let n = v.as_f64().or(v.as_bool().map(|b| b as u8 as f64));
                let n = n.unwrap_or_else(|| panic!("{}: no {}", kind.name(), f.key));
                assert!((f.min as f64..=f.max as f64).contains(&n), "{}", f.key);
            }
            let back: DeviceEntry = serde_json::from_value(json).unwrap();
            assert_eq!(back.device(48_000), d);
            // Settings from before a kind grew a field still load.
            let bare: DeviceEntry =
                serde_json::from_value(serde_json::json!({ "id": 1, "kind": tag })).unwrap();
            assert_eq!(bare.device(48_000), d);
        }
    }

    #[test]
    fn wild_values_clamp_to_each_field() {
        let wild = DeviceParams::Limiter(LimiterParams {
            ceiling_db: 12.0,
            lookahead_ms: f32::NAN,
            release_ms: -5.0,
            ..LimiterParams::default()
        });
        let DeviceParams::Limiter(l) = wild.clamped() else {
            panic!()
        };
        assert_eq!(
            (l.ceiling_db, l.lookahead_ms, l.release_ms),
            (0.0, 0.0, 1.0)
        );
    }

    #[test]
    fn clones_share_the_running_effect_and_copies_do_not() {
        let d = Device::new(1, DeviceParams::default_for(DeviceKind::Reverb), 48_000);
        let mut edited = d.clone();
        assert!(edited.set_params(
            DeviceParams::Reverb(ReverbParams {
                decay_s: 5.0,
                ..ReverbParams::default()
            }),
            48_000
        ));
        assert_eq!(edited.fx_key(), d.fx_key());
        assert_ne!(d.copy(2).fx_key(), d.fx_key());
        assert_ne!(d.at_rate(44_100).fx_key(), d.fx_key());
    }
}
