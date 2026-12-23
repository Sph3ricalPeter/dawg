/**
 * The controls a clip of automation can drive, by the engine's own table
 * (`api.controlTable`): their ranges and travel, their names, and values
 * written and read in real units. Knobs, curves and the clip inspector all
 * go by it, so they never disagree.
 */

import { MASTER, type AutoClipState, type AutoLaneState, type ControlInfo, type DeviceKind, type DeviceState, type SessionState, type Target } from "./api";
import { controlTable } from "./control-table";
import { type Curves, curvesOf, targetKey, travelOf, valueOf } from "./automation";
import { fmtHz } from "./eq";
import { openCutoff } from "./filter";
import { fmtDb, fmtTime, MIN_GAIN_DB } from "./format";
import { fmtBars } from "./grid";
import { parseDb } from "./knob";
import { chainOf, channelName, channelNumber, fmtPan, MASTER_COLOR, mixerOrder } from "./mixer";
import { trackColor } from "./timeline";
import { type Draft, gridOf, shownLanes, useSession } from "@/stores/session-store";
import { deviceDef, deviceNames } from "@/devices";

/** A device kind's control by its key in the params. */
export function deviceControl(kind: DeviceKind, key: string): ControlInfo | null {
  return controlTable()?.devices.find((d) => d.kind === kind)?.controls.find((c) => c.key === key) ?? null;
}

function findDevice(s: SessionState, id: number): DeviceState | null {
  for (const c of [s.masterChain, ...s.tracks.map((t) => t.chain)]) {
    const d = c.find((x) => x.id === id);
    if (d) return d;
  }
  return null;
}

/** What `target` is, if it's in the session and can be automated. */
export function controlInfo(s: SessionState, target: Target): ControlInfo | null {
  const table = controlTable();
  if (!table) return null;
  let info: ControlInfo | null = null;
  switch (target.type) {
    case "device_param": {
      const d = findDevice(s, target.device);
      info = d && deviceControl(d.kind, target.param);
      break;
    }
    case "device_on":
      info = findDevice(s, target.device) && table.power;
      break;
    case "volume":
      info = target.channel === MASTER || s.tracks.some((t) => t.id === target.channel) ? table.volume : null;
      break;
    case "pan":
      info = s.tracks.some((t) => t.id === target.channel) ? table.pan : null;
      break;
    case "send":
      info = s.tracks.find((t) => t.id === target.from)?.sends.some((x) => x.to === target.to) ? table.send : null;
      break;
  }
  return info?.automatable ? info : null;
}

/** The travel a double-click puts the control at: its default. */
export function defaultTravel(s: SessionState, target: Target): number {
  const info = controlInfo(s, target);
  if (!info) return 0;
  switch (target.type) {
    case "volume":
    case "send":
    case "pan":
      return travelOf(info, 0);
    case "device_on":
      return 1;
    case "device_param": {
      const d = findDevice(s, target.device)!;
      // A high pass is open at the bottom, as its card's reset has it.
      const open = d.kind === "filter" && target.param === "cutoffHz" ? openCutoff(d.type) : null;
      return travelOf(info, open ?? paramNumber(info, (deviceDef(d.kind).defaults as unknown as Record<string, unknown>)[target.param]));
    }
  }
}

/** A device's param as the table counts it: 0 or 1 for a switch, the place
 * in `choices` for a choice. */
export function paramNumber(info: ControlInfo, v: unknown): number {
  if (info.unit === "choice") return Math.max(0, info.choices?.findIndex((c) => c.value === v) ?? 0);
  return Number(v);
}

/** The control's own value, as last set by hand, in real units. */
export function ownValue(s: SessionState, target: Target): number {
  switch (target.type) {
    case "volume":
      return target.channel === MASTER ? s.masterDb : (s.tracks.find((t) => t.id === target.channel)?.gainDb ?? 0);
    case "pan":
      return s.tracks.find((t) => t.id === target.channel)?.pan ?? 0;
    case "send":
      return s.tracks.find((t) => t.id === target.from)?.sends.find((x) => x.to === target.to)?.gainDb ?? 0;
    case "device_on":
      return findDevice(s, target.device)?.on ? 1 : 0;
    case "device_param": {
      const d = findDevice(s, target.device);
      const info = d && deviceControl(d.kind, target.param);
      return info ? paramNumber(info, (d as unknown as Record<string, unknown>)[target.param]) : 0;
    }
  }
}

/** The channel a target is on: its clips take that channel's colour. */
export function targetChannel(s: SessionState, target: Target): number | null {
  switch (target.type) {
    case "volume":
    case "pan":
      return target.channel;
    case "send":
      return target.from;
    default:
      if (s.masterChain.some((d) => d.id === target.device)) return MASTER;
      return s.tracks.find((t) => t.chain.some((d) => d.id === target.device))?.id ?? null;
  }
}

/* ---- The control picker's pages ---- */

/** A channel's controls, as the picker lists them. */
export interface ChannelTargets {
  /** Volume, pan and sends. */
  own: { target: Target; name: string }[];
  devices: { id: number; name: string; controls: { target: Target; name: string }[] }[];
}

export function channelLabels(s: SessionState): { id: number; number: number; name: string }[] {
  return mixerOrder(s.tracks).map((id) => ({ id, number: channelNumber(s, id), name: channelName(s, id) }));
}

export function targetsOf(s: SessionState, channel: number): ChannelTargets {
  const chain = chainOf(s, channel);
  const names = deviceNames(chain);
  const track = s.tracks.find((t) => t.id === channel);
  return {
    own: [
      { target: { type: "volume", channel }, name: "Volume" },
      ...(track
        ? [
            { target: { type: "pan", channel } as Target, name: "Pan" },
            ...track.sends.map((x) => ({ target: { type: "send", from: channel, to: x.to } as Target, name: `Send to ${channelName(s, x.to)}` })),
          ]
        : []),
    ],
    devices: chain.map((d, i) => ({
      id: d.id,
      name: names[i],
      controls: [
        ...(controlTable()?.devices.find((k) => k.kind === d.kind)?.controls ?? [])
          .filter((c) => c.automatable)
          .map((c) => ({ target: { type: "device_param", device: d.id, param: c.key } as Target, name: c.name })),
        { target: { type: "device_on", device: d.id }, name: "Power" },
      ],
    })),
  };
}

/** "Reverb · Mix", "Volume", "Send to Master": a target without its
 * channel. */
export function targetName(s: SessionState, target: Target): string {
  const key = targetKey(target);
  const at = targetsOf(s, targetChannel(s, target) ?? MASTER);
  const own = at.own.find((c) => targetKey(c.target) === key);
  if (own) return own.name;
  for (const d of at.devices) for (const c of d.controls) if (targetKey(c.target) === key) return `${d.name} · ${c.name}`;
  return "Automation";
}

/* ---- Values, written and read ---- */

type Shown = Pick<ControlInfo, "unit" | "min" | "max" | "scale" | "choices">;

/** A value in the control's real units: "1.20 kHz", "−6.0 dB", "35%",
 * "On", "Low pass". */
export function fmtControl(info: Shown, v: number): string {
  switch (info.unit) {
    case "db":
      return fmtDb(v);
    case "db_span":
      return `${v.toFixed(1)} dB`;
    case "ms":
      return v < 10 ? `${v.toFixed(1)} ms` : v < 1000 ? `${Math.round(v)} ms` : `${(v / 1000).toFixed(2)} s`;
    case "seconds":
      return v < 10 ? `${v.toFixed(2)} s` : `${v.toFixed(1)} s`;
    case "hz":
      return fmtHz(v);
    case "percent":
      return `${Math.round(v * 100)}%`;
    case "ratio":
      return `${v < 10 ? v.toFixed(1) : Math.round(v)}:1`;
    case "number":
      return `${Math.round(v * 100) / 100}`;
    case "resonance":
      return `${Math.round(travelOf(info as ControlInfo, v) * 100)}%`;
    case "flag":
      return v ? "On" : "Off";
    case "choice":
      return info.choices?.[Math.round(v)]?.name ?? "";
    case "pan":
      return fmtPan(v);
  }
}

/** What someone typed as a value of the control ("1.2k", "-6", "35%",
 * "on", "L40"), in range; null when it doesn't read as one. */
export function parseControl(info: ControlInfo, text: string): number | null {
  const t = text.trim().replace(/−/g, "-").toLowerCase();
  if (!t) return null;
  const n = parseFloat(t.replace(",", "."));
  let v: number;
  switch (info.unit) {
    case "db":
    case "db_span": {
      const db = parseDb(t);
      v = db === -Infinity ? MIN_GAIN_DB : db;
      break;
    }
    case "hz":
      v = /k/.test(t) ? n * 1000 : n;
      break;
    case "ms":
      v = /\ds|\d\s+s/.test(t) ? n * 1000 : n;
      break;
    case "seconds":
      v = /ms/.test(t) ? n / 1000 : n;
      break;
    case "percent":
      v = n / 100;
      break;
    case "resonance":
      v = valueOf(info, n / 100);
      break;
    case "flag":
      v = /^(on|yes|1)/.test(t) ? 1 : /^(off|no|0)/.test(t) ? 0 : NaN;
      break;
    case "choice": {
      const i = info.choices?.findIndex((c) => c.name.toLowerCase().startsWith(t)) ?? -1;
      v = i >= 0 ? i : NaN;
      break;
    }
    case "pan":
      v = /^c/.test(t) ? 0 : /^[lr]/.test(t) ? (parseFloat(t.slice(1)) / 100) * (t[0] === "l" ? -1 : 1) : n / 100;
      break;
    default:
      v = n;
  }
  return Number.isFinite(v) ? Math.min(info.max, Math.max(info.min, v)) : null;
}

/* ---- What drives a control right now ---- */

const curves = new WeakMap<AutoLaneState[], Curves>();

/** The curves in effect, with any drag applied: worked out once per
 * version of the lanes. */
export function curvesNow(st: { session: SessionState | null; draft: Draft | null }): Curves | null {
  if (!st.session?.automationLanes.length) return null;
  const lanes = shownLanes(st.session, st.draft);
  let c = curves.get(lanes);
  if (!c) curves.set(lanes, (c = curvesOf(lanes)));
  return c;
}

/** Every clip that drives `target`, on lanes that are off too. */
export function clipsFor(s: SessionState, target: Target): { lane: AutoLaneState; clip: AutoClipState }[] {
  const key = targetKey(target);
  return s.automationLanes.flatMap((lane) => lane.clips.filter((c) => targetKey(c.target) === key).map((clip) => ({ lane, clip })));
}

/** A channel's clip colour. */
export function channelColor(s: SessionState, channel: number | null): string {
  const i = s.tracks.findIndex((t) => t.id === channel);
  return i < 0 ? MASTER_COLOR : trackColor(i, s.tracks[i].color, s.tracks[i].category);
}

/** A place on the timeline as the ruler counts: "5.1.1" or "0:12.500". */
export function fmtAt(frame: number): string {
  const st = useSession.getState();
  const rate = st.session?.rate ?? 48_000;
  return gridOf(st).units === "bars" ? fmtBars(frame, rate, st.session?.bpm ?? 120) : fmtTime(frame / rate);
}
