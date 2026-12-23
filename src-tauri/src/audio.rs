//! The output device. Opened on first play, rebuilt after the device goes
//! away; all the real-time work is in `dawg_core::player`.

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use dawg_core::player::{player, Player, PlayerHandle, PlayerMsg, Spectrum};
use dawg_core::{Project, Target};

/// Frames converted per pass for devices that don't take `f32`.
const CONVERT_FRAMES: usize = 1024;

struct Output {
    handle: PlayerHandle,
    dead: Arc<std::sync::atomic::AtomicBool>,
    /// Dropping it ends the thread that owns the stream.
    _stop: mpsc::Sender<()>,
}

#[derive(Default)]
pub struct Audio {
    output: Option<Output>,
    project: Option<Arc<Project>>,
    /// Automated controls held by hand, and where on their travel.
    overrides: Vec<(Target, f64)>,
    /// The player holds a browser preview, not the session.
    previewing: bool,
}

impl Audio {
    /// The project to play from now on.
    pub fn set_project(&mut self, project: Arc<Project>) {
        self.project = Some(project.clone());
        if self.previewing {
            // Play swaps it in.
            return;
        }
        if let Some(out) = &mut self.output {
            out.handle.send(PlayerMsg::Project(project));
        }
    }

    /// The automated controls held by hand from now on; the rest follow
    /// their curves. A preview has no automation, so they don't touch it.
    pub fn set_overrides(&mut self, overrides: Vec<(Target, f64)>) {
        if overrides == self.overrides {
            return;
        }
        let old = std::mem::replace(&mut self.overrides, overrides);
        if let Some(out) = &mut self.output {
            for &(target, _) in &old {
                if !self.overrides.iter().any(|o| o.0 == target) {
                    out.handle.send(PlayerMsg::Release(Some(target)));
                }
            }
            for &(target, travel) in &self.overrides {
                if !old.contains(&(target, travel)) {
                    out.handle.send(PlayerMsg::Override { target, travel });
                }
            }
        }
    }

    pub fn play(&mut self, from: u64, to: u64, looping: Option<u64>) -> Result<(), String> {
        let project = self.project.clone().ok_or("nothing to play")?;
        self.ready(project.clone())?;
        let out = self.output.as_mut().expect("output is open");
        if self.previewing {
            out.handle.send(PlayerMsg::Project(project));
            self.previewing = false;
        }
        if !out.handle.send(PlayerMsg::Play { from, to, looping }) {
            return Err("the audio device stopped responding".into());
        }
        Ok(())
    }

    /// Moves where the session's playback stops or loops back without
    /// seeking. Does nothing while stopped or previewing.
    pub fn set_bounds(&mut self, to: u64, looping: Option<u64>) {
        if self.previewing {
            return;
        }
        if let Some(out) = &mut self.output {
            out.handle.send(PlayerMsg::Bounds { to, looping });
        }
    }

    /// The open output, opened (or reopened) with `project` if need be.
    fn ready(&mut self, project: Arc<Project>) -> Result<&mut Output, String> {
        let dead = self
            .output
            .as_ref()
            .is_none_or(|o| o.dead.load(std::sync::atomic::Ordering::Relaxed));
        if dead {
            self.output = None;
            let mut out = open(project)?;
            // A new player holds nothing yet.
            for &(target, travel) in &self.overrides {
                out.handle.send(PlayerMsg::Override { target, travel });
            }
            self.output = Some(out);
            self.previewing = false;
        }
        Ok(self.output.as_mut().expect("output just opened"))
    }

    /// Plays `project` (a file from the browser) from `from` to `to` in
    /// place of the session, which comes back on the next [`Audio::play`].
    pub fn preview(&mut self, project: Arc<Project>, from: u64, to: u64) -> Result<(), String> {
        let out = self.ready(project.clone())?;
        out.handle.send(PlayerMsg::Project(project));
        if !out.handle.send(PlayerMsg::Play {
            from,
            to,
            looping: None,
        }) {
            return Err("the audio device stopped responding".into());
        }
        self.previewing = true;
        Ok(())
    }

    pub fn stop_preview(&mut self) {
        if self.previewing {
            self.stop();
        }
    }

    pub fn preview_status(&mut self) -> (bool, u64) {
        match &mut self.output {
            Some(out) if self.previewing => {
                out.handle.collect();
                (out.handle.playing(), out.handle.position())
            }
            _ => (false, 0),
        }
    }

    pub fn stop(&mut self) {
        if let Some(out) = &mut self.output {
            out.handle.send(PlayerMsg::Stop);
        }
    }

    /// Whether it is playing, the timeline frame being heard, each
    /// channel's peak level (left, right) since the last call, the
    /// master's, and each compressor's most gain reduction (by device id).
    pub fn status(&mut self) -> Status {
        let tracks = self.project.as_ref().map_or(0, |p| p.tracks.len());
        match &mut self.output {
            // A preview isn't the session playing.
            Some(out) if !self.previewing => {
                out.handle.collect();
                Status {
                    playing: out.handle.playing(),
                    position: out.handle.position(),
                    levels: out.handle.take_peaks(tracks),
                    master: out.handle.take_master_peak(),
                    reduction: out.handle.take_reduction(),
                }
            }
            Some(out) => {
                out.handle.collect();
                Status::default()
            }
            None => Status::default(),
        }
    }
}

/// What the transport reports.
#[derive(Default)]
pub struct Status {
    pub playing: bool,
    pub position: u64,
    pub levels: Vec<[f32; 2]>,
    pub master: [f32; 2],
    pub reduction: Vec<(u64, f32)>,
}

impl Audio {
    /// The spectrum after `device` since the last call, and from now on
    /// listens to it; `None` stops listening.
    pub fn spectrum(&mut self, device: Option<u64>) -> Option<Spectrum> {
        let rate = self.project.as_ref()?.sample_rate;
        self.output.as_mut()?.handle.spectrum(device, rate)
    }
}

fn open(project: Arc<Project>) -> Result<Output, String> {
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dead2 = dead.clone();
    // Streams aren't `Send` on every platform, so one thread builds, owns and
    // finally drops it.
    thread::Builder::new()
        .name("dawg-audio".into())
        .spawn(move || match build(project, dead2) {
            Ok((stream, handle)) => {
                let _ = ready_tx.send(Ok(handle));
                let _ = stop_rx.recv();
                drop(stream);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })
        .map_err(|e| e.to_string())?;
    let handle = ready_rx
        .recv()
        .map_err(|_| "the audio thread quit".to_string())??;
    Ok(Output {
        handle,
        dead,
        _stop: stop_tx,
    })
}

fn build(
    project: Arc<Project>,
    dead: Arc<std::sync::atomic::AtomicBool>,
) -> Result<(cpal::Stream, PlayerHandle), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or("no audio output device")?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("can't use the audio device: {e}"))?;
    let config = supported.config();
    let (player, handle) = player(project, config.sample_rate, config.channels as usize);
    let on_error = move |e: cpal::Error| {
        if !matches!(e.kind(), cpal::ErrorKind::DeviceChanged) {
            eprintln!("audio device error: {e}");
            dead.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let stream = match supported.sample_format() {
        SampleFormat::F32 => {
            let mut player = player;
            device.build_output_stream(
                config,
                move |out: &mut [f32], _| player.fill(out),
                on_error,
                None,
            )
        }
        SampleFormat::I16 => build_converting::<i16>(&device, config, player, on_error),
        SampleFormat::I32 => build_converting::<i32>(&device, config, player, on_error),
        SampleFormat::U16 => build_converting::<u16>(&device, config, player, on_error),
        other => return Err(format!("the audio device wants {other} samples")),
    }
    .map_err(|e| format!("can't open the audio device: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("can't start the audio device: {e}"))?;
    Ok((stream, handle))
}

fn build_converting<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut player: Player,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = config.channels as usize;
    let mut scratch = vec![0.0f32; CONVERT_FRAMES * ch];
    device.build_output_stream(
        config,
        move |out: &mut [T], _| {
            for chunk in out.chunks_mut(CONVERT_FRAMES * ch) {
                let buf = &mut scratch[..chunk.len()];
                player.fill(buf);
                for (o, &s) in chunk.iter_mut().zip(buf.iter()) {
                    *o = T::from_sample(s);
                }
            }
        },
        on_error,
        None,
    )
}
