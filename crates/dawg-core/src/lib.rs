//! Headless core of dawg: the project model and the mixer that renders it.
//!
//! Nothing here knows about the UI or the audio device. The app, the CLI and
//! the MCP server all drive the same types, and every render goes through
//! [`Renderer::process`], the function the audio callback calls. That keeps
//! playback and export sample-identical and lets the golden-render tests cover
//! the real-time path.

pub mod analysis;
pub mod automation;
pub mod category;
pub mod command;
pub mod device;
pub mod eq;
pub mod file;
mod follow;
pub mod fx;
pub mod history;
mod model;
pub mod mp3;
pub mod peaks;
pub mod player;
pub mod project_file;
mod render;
pub mod resample;
pub mod save;
pub mod session;
pub mod stretch;
pub mod wav;

pub use automation::{AutoClip, AutoLane, AutoPoint, AutoShape, ParamKey, Target};
pub use command::{Command, CommandError};
pub use device::{Device, DeviceEntry, DeviceKind, DeviceParams};
pub use eq::{BandKind, Eq, EqBand};
pub use model::{
    Clip, EnvPoint, FadeCurve, Project, Send, Source, Track, ENV_MAX, MASTER, MAX_TAIL_SECONDS,
};
pub use render::{render, Renderer, OUT_CHANNELS};
pub use session::Session;

/// Version of the core crate, shared with the app so both report the same build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
