import { invoke } from "@tauri-apps/api/core";

/** Mirrors `dawg_core::wav::WavFormat`. */
export interface WavFormat {
  channels: number;
  sampleRate: number;
  bits: number;
  containerBytes: number;
  float: boolean;
}

/** Mirrors `dawg_core::EnvPoint`: a source frame, a linear gain (0 to 1.25)
 * and, as an `AutoPoint`, the segment after it; what is left out is a
 * straight line's. */
export interface EnvPoint {
  at: number;
  gain: number;
  tension?: number;
  shape?: AutoShape;
  steps?: number;
  /** A hold or stairs turned around with its clip: it jumps at the start of
   * each step. */
  mirrored?: boolean;
}

/** Mirrors `dawg_core::session::ClipState`. Frames throughout. */
export interface ClipState {
  id: number;
  source: number;
  start: number;
  offset: number;
  len: number;
  gainDb: number;
  fadeIn: number;
  fadeOut: number;
  envelope: EnvPoint[];
  /** Timeline frames per source frame (1 = as recorded). */
  stretch: number;
  /** Semitones. */
  pitch: number;
  fadeInCurve: FadeCurve;
  fadeOutCurve: FadeCurve;
  /** Plays backwards; `offset` and the envelope count from the source's end. */
  reversed: boolean;
}

/** Mirrors `dawg_core::FadeCurve`. */
export type FadeCurve = "linear" | "exp" | "s";

/** Mirrors `dawg_core::eq::BandKind`. */
export type BandKind = "bell" | "low_shelf" | "high_shelf" | "low_cut" | "high_cut" | "notch" | "band_pass";

/** Mirrors `dawg_core::EqBand`. */
export interface EqBand {
  kind: BandKind;
  /** Hz. */
  freq: number;
  /** Bells and shelves. */
  gainDb: number;
  q: number;
  /** Cuts: dB per octave, one of 6, 12, 18, 24, 36, 48. */
  slope: number;
  on: boolean;
}

/** Mirrors `dawg_core::device::DeviceKind`. */
export type DeviceKind = "eq" | "filter" | "compressor" | "limiter" | "reverb" | "delay" | "utility";

/** Mirrors `dawg_core::device::FilterType`. */
export type FilterType = "low_pass" | "high_pass" | "band_pass" | "notch";

/** Mirrors `dawg_core::device::FilterParams`. */
export interface FilterParams {
  type: FilterType;
  /** A low pass at 20000 and a high pass at 20 change nothing. */
  cutoffHz: number;
  /** Resonance, 0.5 to 12; 0.71 has no peak. */
  q: number;
  /** dB per octave: 12 or 24. */
  slope: number;
}

/** Mirrors `dawg_core::device::CompParams`. */
export interface CompParams {
  thresholdDb: number;
  ratio: number;
  attackMs: number;
  releaseMs: number;
  kneeDb: number;
  makeupDb: number;
  /** Wet share, 0 to 1. */
  mix: number;
}

/** Mirrors `dawg_core::device::UtilityParams`. */
export interface UtilityParams {
  gainDb: number;
  /** 0 mono, 1 as is, 2 twice as wide. */
  width: number;
  mono: boolean;
  flipL: boolean;
  flipR: boolean;
  dc: boolean;
}

/** Mirrors `dawg_core::device::LimiterParams`. */
export interface LimiterParams {
  /** Gain into the limiter. */
  gainDb: number;
  /** The loudest the output gets. */
  ceilingDb: number;
  releaseMs: number;
  /** Delays the channel by as much. */
  lookaheadMs: number;
  /** Ducking (with a sidechain): the key level where it starts. */
  thresholdDb: number;
  /** Ducking: how fast it pulls down. */
  attackMs: number;
  /** Ducking: the most it pulls down. */
  depthDb: number;
}

/** Mirrors `dawg_core::device::ReverbParams`. */
export interface ReverbParams {
  /** Wet share, 0 to 1. */
  mix: number;
  /** Room size, 0 to 1. */
  size: number;
  /** Seconds for the tail to fall 60 dB. */
  decayS: number;
  predelayMs: number;
  /** Highs above this die sooner. */
  dampHz: number;
  lowCutHz: number;
}

/** Mirrors `dawg_core::device::DelayParams`. */
export interface DelayParams {
  /** Follow the tempo (`beats`) instead of `timeMs`. */
  sync: boolean;
  /** The delay in quarter notes when synced. */
  beats: number;
  timeMs: number;
  /** 0 to 0.95. */
  feedback: number;
  /** Wet share, 0 to 1. */
  mix: number;
  pingPong: boolean;
  highCutHz: number;
  lowCutHz: number;
}

/** Mirrors `dawg_core::device::DeviceParams` (serde tag "kind"). A new
 * kind is a line here and a file in `src/devices`. */
export type DeviceParams =
  | { kind: "eq"; bands: EqBand[] }
  | ({ kind: "filter" } & FilterParams)
  | ({ kind: "compressor" } & CompParams)
  | ({ kind: "limiter" } & LimiterParams)
  | ({ kind: "reverb" } & ReverbParams)
  | ({ kind: "delay" } & DelayParams)
  | ({ kind: "utility" } & UtilityParams);

/** Mirrors `dawg_core::device::DeviceEntry`: a device in a chain. */
export type DeviceState = { id: number; on: boolean; sidechain?: number | null } & DeviceParams;

/** Mirrors `dawg_core::session::SendState`. */
export interface SendState {
  /** A channel id, or 0 for the master. */
  to: number;
  gainDb: number;
}

/** The master's channel id in sends and device commands. */
export const MASTER = 0;

/** Mirrors `dawg_core::session::TrackState`: a mixer channel, with a
 * timeline lane unless it's mixer-only. */
export interface TrackState {
  id: number;
  /** Clip palette index; null colours by its category, else by position. */
  color: number | null;
  /** A `lib/categories.ts` id. */
  category: string | null;
  name: string;
  gainDb: number;
  pan: number;
  muted: boolean;
  solo: boolean;
  clips: ClipState[];
  /** Has a timeline lane; a mixer-only channel doesn't. */
  lane: boolean;
  /** Devices in signal order. */
  chain: DeviceState[];
  /** Where its output goes; empty is "No output". */
  sends: SendState[];
}

/** Mirrors `dawg_core::session::SourceState`. */
export interface SourceState {
  id: number;
  name: string;
  path: string;
  /** At the session's rate. */
  frames: number;
  channels: number;
  /** The file's own rate. */
  rate: number;
  /** A project's file that wasn't found; its clips play silence. */
  missing: boolean;
}

/** Mirrors `dawg_core::AutoShape`: how a curve goes from a point to the
 * next. */
export type AutoShape = "curve" | "s" | "hold" | "stairs";

/** Mirrors `dawg_core::AutoPoint`, a point and the segment after it. */
export interface AutoPoint {
  /** Frames from the start of the curve (the clip starts `offset` into it). */
  at: number;
  /** The control's travel, 0 to 1; `ControlInfo` maps it to real units. */
  value: number;
  /** -1 to 1, 0 is straight. */
  tension: number;
  shape: AutoShape;
  /** Stairs only, 2 to 32. */
  steps: number;
}

/** A point as a command takes it. */
export type NewAutoPoint = Pick<AutoPoint, "at" | "value"> & Partial<AutoPoint>;

/** Mirrors `dawg_core::Target`: the control an automation clip drives.
 * Channel 0 is the master. */
export type Target =
  | { type: "device_param"; device: number; param: string }
  | { type: "device_on"; device: number }
  | { type: "volume"; channel: number }
  | { type: "pan"; channel: number }
  | { type: "send"; from: number; to: number };

/** Mirrors `dawg_core::session::AutoClipState`. Frames throughout. */
export interface AutoClipState {
  id: number;
  start: number;
  length: number;
  /** Where in the curve the clip starts. */
  offset: number;
  target: Target;
  points: AutoPoint[];
  /** What it drives: "C2 Pad · Reverb · Mix". */
  name: string;
}

/** Mirrors `dawg_core::session::AutoLaneState`. */
export interface AutoLaneState {
  id: number;
  name: string;
  /** Off, its clips do nothing. */
  on: boolean;
  /** The track it sits under; null is the bottom of the timeline. */
  under: number | null;
  clips: AutoClipState[];
}

/** Mirrors `dawg_core::automation::Override`. */
export interface Override {
  target: Target;
  /** Real units, dB for a level; 0 or 1 for a switch, the place in
   * `choices` for a choice. */
  value: number;
}

/** Mirrors `dawg_core::fx::Scale`: how travel maps to the value. */
export type Scale = "linear" | "log" | "stepped" | "volume";

/** Mirrors `dawg_core::automation::ControlInfo`. */
export interface ControlInfo {
  /** The key in the device's params. */
  key: string;
  name: string;
  /** `percent` runs 0 to 1. */
  unit:
    | "db"
    | "db_span"
    | "ms"
    | "seconds"
    | "hz"
    | "percent"
    | "ratio"
    | "number"
    | "resonance"
    | "flag"
    | "choice"
    | "pan";
  /** Real units; for a choice, places in `choices`. */
  min: number;
  max: number;
  scale: Scale;
  automatable: boolean;
  /** Choices only: each value as the params have it. */
  choices?: { value: string | number; name: string }[];
}

/** Mirrors `dawg_core::automation::ControlTable`: every control there is. */
export interface ControlTable {
  /** An EQ's bands are a list, so it has no controls here. */
  devices: { kind: DeviceKind; controls: ControlInfo[] }[];
  volume: ControlInfo;
  pan: ControlInfo;
  send: ControlInfo;
  /** Any device's power. */
  power: ControlInfo;
}

/** Mirrors `dawg_core::file::Codec`. */
export type Codec = "wav" | "mp3";

/** Mirrors `dawg_core::session::SessionState`. */
export interface SessionState {
  /** An audio file being edited ("Edit in dawg") rather than a project. */
  scratch: boolean;
  /** The audio file a scratch session edits. */
  path: string | null;
  /** The project's .dawg file, once saved. */
  project: string | null;
  /** The audio file's name, the project's, or "Untitled". */
  name: string;
  /** For a project, what a mixdown defaults to. */
  codec: Codec;
  /** For MP3, `bits` and `containerBytes` are 0. */
  format: WavFormat;
  /** MP3 average bitrate. */
  kbps: number | null;
  frames: number;
  /** The session's sample rate. */
  rate: number;
  tracks: TrackState[];
  /** Master volume. */
  masterDb: number;
  /** The master's devices. */
  masterChain: DeviceState[];
  /** Tempo of the bars-and-beats grid. */
  bpm: number;
  /** Rows of automation, from the top of the timeline down. */
  automationLanes: AutoLaneState[];
  /** Automated controls held by hand until "Back to automation". Not part of
   * the project: never saved, undone or exported. */
  overrides: Override[];
  sources: SourceState[];
  /** What a mixdown covers: first clip heard to the end of the last. */
  start: number;
  /** Frames the mix rings on after the last clip: reverb and delay tails. */
  tail: number;
  end: number;
  /** Export saves the original file's clip as is, not a mixdown. */
  simple: boolean;
  dirty: boolean;
  canUndo: boolean;
  canRedo: boolean;
  /** Edits that can be undone, oldest first. */
  history: HistoryEntry[];
  /** Undone edits that can be redone, the next one first. */
  future: HistoryEntry[];
  extraChunks: string[];
  truncated: boolean;
}

/** Mirrors `dawg_core::session::ExportOptions`; null keeps the default. */
export interface ExportOptions {
  /** Timeline frames to mix; default first clip heard to the last's end. */
  range: [number, number] | null;
  /** WAV depth: 16, 24 or 32 (float). */
  bits: number | null;
  rate: number | null;
  kbps: number | null;
}

/** Mirrors `dawg_core::session::HistoryEntry`. */
export interface HistoryEntry {
  label: string;
  /** ms since the Unix epoch. */
  at: number;
  /** The icon: the kind of edit ("eq", "volume", "ai", …). */
  kind: string;
  /** Where it happened, outermost first: ["Vocals", "EQ", "Band 2 Bell"]. */
  place: string[];
  /** The values before and after: "Q 9.49 → 3.14". */
  change: string;
  /** Edits folded into the step by a run of quick nudges. */
  edits: number;
  /** Separate changes `change` sums up, when it is a summary. */
  changes: number;
}

/** Mirrors `dawg_core::session::Placement`. */
export interface Placement {
  /** End to end on this track; null puts each file on a new track. */
  track: number | null;
  start: number;
  /** Each file's category, from its Browser labels, by position in the
   * list of paths. A track without one takes the first that lands on it. */
  categories?: (string | null)[];
}

/** Mirrors `dawg_core::session::Imported`. */
export interface Imported {
  clips: number[];
  failed: [string, string][];
}

/** Mirrors `dawg_core::session::SavePreview`. */
export interface SavePreview {
  framesBefore: number;
  framesAfter: number;
  cutStart: number;
  cutEnd: number;
  /** null when the result is silent. */
  peakDb: number | null;
  clipped: boolean;
  untouched: boolean;
}

/** Mirrors `dawg_core::Command` (serde tag "type"). Tracks and clips by id. */
export type Command =
  | { type: "trim_clip"; clip: number; start: number; offset: number; len: number }
  | { type: "move_clip"; clip: number; track: number; start: number }
  | { type: "set_clip_gain"; clip: number; gain_db: number }
  | {
      type: "set_clip_fades";
      clip: number;
      fade_in: number;
      fade_out: number;
      curve_in?: FadeCurve;
      curve_out?: FadeCurve;
    }
  | { type: "reverse_clip"; clip: number; reversed: boolean }
  | { type: "set_envelope"; clip: number; points: EnvPoint[] }
  | { type: "stretch_clip"; clip: number; stretch: number; start?: number }
  | { type: "set_clip_pitch"; clip: number; semitones: number }
  | { type: "add_clip"; source: number; track: number; start: number }
  | { type: "delete_clip"; clip: number }
  | { type: "split_clip"; clip: number; at: number }
  | { type: "duplicate_clip"; clip: number }
  | { type: "add_track"; name: string; lane?: boolean }
  | { type: "delete_track"; track: number }
  | { type: "duplicate_track"; track: number }
  | { type: "set_track_lane"; track: number; lane: boolean }
  | { type: "add_device"; channel: number; kind: DeviceKind; index?: number; params?: DeviceParams }
  | { type: "set_device"; device: number; params?: DeviceParams; on?: boolean }
  | { type: "move_device"; device: number; channel: number; index: number }
  | { type: "copy_device"; device: number; channel: number; index: number }
  | { type: "remove_device"; device: number }
  | { type: "set_sidechain"; device: number; from: number | null }
  | { type: "set_send"; from: number; to: number; gain_db: number }
  | { type: "remove_send"; from: number; to: number }
  | { type: "rename_track"; track: number; name: string }
  | {
      type: "set_track_mix";
      track: number;
      gain_db?: number;
      pan?: number;
      muted?: boolean;
      solo?: boolean;
    }
  | { type: "set_track_eq"; track: number; bands: EqBand[]; bypass?: boolean }
  | { type: "set_master_gain"; gain_db: number }
  | { type: "set_tempo"; bpm: number }
  | { type: "move_track"; track: number; index: number }
  | { type: "set_track_color"; track: number; color: number | null }
  | { type: "set_track_category"; track: number; category: string | null }
  | { type: "add_automation_lane"; under?: number; name?: string }
  | { type: "move_automation_lane"; lane: number; under?: number }
  | { type: "set_automation_lane"; lane: number; name?: string; on?: boolean }
  | { type: "delete_automation_lane"; lane: number }
  /** Without `lane` it finds or makes one; without `points` it is flat. */
  | {
      type: "add_automation";
      target: Target;
      start: number;
      length: number;
      lane?: number;
      points?: NewAutoPoint[];
    }
  | { type: "set_automation"; clip: number; points: NewAutoPoint[] }
  | { type: "set_automation_target"; clip: number; target: Target }
  | { type: "move_automation"; clip: number; start: number; lane?: number }
  | { type: "trim_automation"; clip: number; start: number; length: number }
  | { type: "split_automation"; clip: number; at: number }
  | { type: "duplicate_automation"; clip: number }
  | { type: "delete_automation"; clip: number }
  | { type: "batch"; commands: Command[]; label?: string };

/** Errors from the Rust side carry a kind to branch on. */
export interface ApiError {
  kind: string;
  message: string;
}

export function isApiError(e: unknown): e is ApiError {
  return typeof e === "object" && e !== null && "kind" in e && "message" in e;
}

export function apiMessage(e: unknown): string {
  if (isApiError(e)) return e.message;
  if (e instanceof Error) return e.message;
  return String(e);
}

export interface Replaced {
  original: string;
  backup: string;
}

/** Mirrors `dawg_core::player::Spectrum`: `db[i]` is at
 * `fromHz × (toHz / fromHz)^(i / (db.length − 1))`. */
export interface Spectrum {
  fromHz: number;
  toHz: number;
  db: number[];
}

/** Mirrors `commands::TabInfo` in the app crate: a tab in the title bar. */
export interface TabInfo {
  id: number;
  name: string;
  scratch: boolean;
  dirty: boolean;
  /** The audio file a scratch tab edits, or the project's file. */
  path: string | null;
}

/** Mirrors `commands::Front`: the tabs and the one in front, with its state. */
export interface Front {
  tabs: TabInfo[];
  active: number | null;
  state: SessionState | null;
  /** It was already open, so its tab came to the front instead. */
  existing: boolean;
}

/** Mirrors `autosave::Recovered` in the app crate. */
export interface RecoveryNote {
  /** Names it for `recover`. */
  key: string;
  name: string;
  project: string | null;
  /** ms since the Unix epoch. */
  savedAt: number;
}

/** Mirrors `recent::Recent` in the app crate. */
export interface RecentProject {
  path: string;
  name: string;
  exists: boolean;
}

/** The Browser's preview pane. */
export interface PreviewInfo {
  seconds: number;
  rate: number;
  channels: number;
  format: string;
  peakDb: number | null;
  peaks: number[];
}

export const api = {
  startupFile: () => invoke<string | null>("startup_file"),
  /** A WAV or MP3 as a scratch session, or a .dawg project, in a tab of its
   * own (or the tab it's already open in). */
  openFile: (path: string) => invoke<Front>("open_file", { path }),
  /** An empty project in a new tab. */
  newProject: () => invoke<Front>("new_project"),
  tabs: () => invoke<Front>("tabs"),
  /** Brings a tab to the front; playback stops. */
  switchTab: (id: number) => invoke<Front>("switch_tab", { id }),
  /** Closes a tab, unsaved edits and all. */
  closeTab: (id: number) => invoke<Front>("close_tab", { id }),
  moveTab: (id: number, index: number) => invoke<Front>("move_tab", { id, index }),
  /** Saves as a project at `path`, or where it was last saved. */
  saveProject: (path: string | null) => invoke<SessionState>("save_project", { path }),
  relinkSource: (source: number, path: string) =>
    invoke<{ state: SessionState; relinked: number }>("relink_source", { source, path }),
  recentProjects: () => invoke<RecentProject[]>("recent_projects"),
  forgetRecentProject: (path: string) => invoke<void>("forget_recent_project", { path }),
  sessionState: () => invoke<SessionState | null>("session_state"),
  apply: (command: Command, transient: boolean) =>
    invoke<SessionState>("apply", { command, transient }),
  /** Holds an automated control at `value` (see `Override`) until it is
   * cleared; does nothing on one with no automation. Returns all held. */
  setOverride: (target: Target, value: number) =>
    invoke<Override[]>("set_override", { target, value }),
  /** "Back to automation", for one control or (null) all of them. */
  clearOverride: (target: Target | null) => invoke<Override[]>("clear_override", { target }),
  /** Every control's range, unit and scale. Never changes. */
  controlTable: () => invoke<ControlTable>("control_table"),
  endGesture: () => invoke<SessionState>("end_gesture"),
  /** A folder's subfolders and audio files, by name. */
  listDir: (path: string) => invoke<{ dirs: string[]; files: string[] }>("list_dir", { path }),
  /** Audio files under `roots` whose names hold every word of `query`. */
  searchFiles: (roots: string[], query: string) => invoke<string[]>("search_files", { roots, query }),
  previewInfo: (path: string, buckets: number) => invoke<PreviewInfo>("preview_info", { path, buckets }),
  /** Plays a file on its own from `from` seconds; the session stays put. */
  previewPlay: (path: string, from: number) => invoke<void>("preview_play", { path, from }),
  previewStop: () => invoke<void>("preview_stop"),
  previewStatus: () => invoke<{ playing: boolean; seconds: number }>("preview_status"),
  /** The installed dawg-cli, if it's next to the app. */
  cliPath: () => invoke<string | null>("cli_path"),
  /** What an agent's `get_selection` sees: clip ids and the ruler range. */
  setSelection: (clips: number[], range: [number, number] | null) =>
    invoke<void>("set_selection", { clips, range }),
  undo: () => invoke<SessionState>("undo"),
  redo: () => invoke<SessionState>("redo"),
  /** Undoes or redoes until `done` edits of the history are applied. */
  jumpHistory: (done: number) => invoke<SessionState>("jump_history", { done }),
  importFiles: (paths: string[], at: Placement) =>
    invoke<{ state: SessionState; imported: Imported }>("import_files", { paths, at }),
  /** `buckets` (min, max) pairs over frames `from..to` of a tab's source. */
  peaks: async (tab: number | null, source: number, from: number, to: number, buckets: number) =>
    new Float32Array(await invoke<ArrayBuffer>("peaks", { tab, source, from, to, buckets })),
  /** Plays `from..to`; with `looping`, jumps back there at `to` until stopped. */
  play: (from: number, to: number, looping: number | null) => invoke<void>("play", { from, to, looping }),
  /** Moves where the playback in progress stops or loops back, without seeking
   * (it jumps to `looping` only if the playhead is outside the loop). */
  setBounds: (to: number, looping: number | null) => invoke<void>("set_bounds", { to, looping }),
  stop: () => invoke<void>("stop"),
  transport: () =>
    invoke<{
      playing: boolean;
      position: number;
      levels: [number, number][];
      master: [number, number];
      /** Each compressor's most gain reduction (dB) since the last call. */
      reduction: [number, number][];
    }>("transport"),
  /** The spectrum after a device (an EQ), from what played since the last
   * call (null when nothing did); `null` stops listening. */
  spectrum: (device: number | null) => invoke<Spectrum | null>("spectrum", { device }),
  savePreview: () => invoke<SavePreview>("save_preview"),
  replaceOriginal: () =>
    invoke<{ state: SessionState; backup: string }>("replace_original"),
  saveAs: (path: string, options: ExportOptions | null = null) => invoke<void>("save_as", { path, options }),
  /** Loudest peak of the mixdown over `range` (or every clip heard), dBFS. */
  mixPeak: (range: [number, number] | null) => invoke<number | null>("mix_peak", { range }),
  lastReplace: () => invoke<Replaced | null>("last_replace"),
  restoreLastReplace: () => invoke<SessionState | null>("restore_last_replace"),
  /** Snapshots unsaved edits for crash recovery (clears it when saved). */
  autosave: () => invoke<void>("autosave"),
  clearAutosave: () => invoke<void>("clear_autosave"),
  /** What earlier runs left unsaved. */
  recovery: () => invoke<RecoveryNote[]>("recovery"),
  /** Opens those, each in a tab of its own. */
  recover: (keys: string[]) => invoke<Front>("recover", { keys }),
  discardRecovery: () => invoke<void>("discard_recovery"),
  /** Shows the file in Explorer. */
  revealPath: (path: string) => invoke<void>("reveal_path", { path }),
};
