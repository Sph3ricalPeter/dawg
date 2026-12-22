/**
 * Channels, chains and routing as the UI needs them: channel numbers, what
 * feeds what (so a send or sidechain that would loop is greyed out before
 * the engine refuses it). Mirrors `dawg_core::model::Project::feeds`. What
 * each kind of device is lives in `src/devices`.
 */

import { MASTER, type DeviceState, type SessionState, type TrackState } from "./api";
import { VOL_MAX, VOL_MIN } from "@/ui/Volume";

/** Most devices a chain holds, as `dawg_core::device::MAX_DEVICES`. */
export const MAX_DEVICES = 16;

/** Loudest a send goes, as `dawg_core::command::MAX_SEND_DB`. */
export const SEND_MAX_DB = 6;

/** A device's settings without its id, power and sidechain. */
export function paramsOf<D extends DeviceState>(d: D): Omit<D, "id" | "on" | "sidechain"> {
  const p: Partial<D> = { ...d };
  delete p.id;
  delete p.on;
  delete p.sidechain;
  return p as Omit<D, "id" | "on" | "sidechain">;
}

export { MASTER_COLOR } from "@/ui/palette";

/** "C3 Snare" */
export function chanLabel(s: SessionState, id: number): string {
  return `C${channelNumber(s, id)} ${channelName(s, id)}`;
}

/** The channels as the mixer orders them: the master, then every track. */
export function mixerOrder(tracks: TrackState[]): number[] {
  return [MASTER, ...tracks.map((t) => t.id)];
}

/** "C", "L40", "R25" */
export function fmtPan(p: number): string {
  const v = Math.round(p * 100);
  return v === 0 ? "C" : v < 0 ? `L${-v}` : `R${v}`;
}

/** A channel's chain; `MASTER` is the master's. */
export function chainOf(s: SessionState, channel: number, tracks: TrackState[] = s.tracks): DeviceState[] {
  if (channel === MASTER) return s.masterChain;
  return tracks.find((t) => t.id === channel)?.chain ?? [];
}

/** The channel a device is on (`MASTER` for the master), or null. */
export function deviceChannel(s: SessionState, device: number): number | null {
  if (s.masterChain.some((d) => d.id === device)) return MASTER;
  return s.tracks.find((t) => t.chain.some((d) => d.id === device))?.id ?? null;
}

/** C0 for the master, then C1, C2… in strip order. */
export function channelNumber(s: SessionState, id: number): number {
  return id === MASTER ? 0 : s.tracks.findIndex((t) => t.id === id) + 1;
}

export function channelName(s: SessionState, id: number): string {
  if (id === MASTER) return "Master";
  const i = s.tracks.findIndex((t) => t.id === id);
  return i < 0 ? "?" : s.tracks[i].name || `Track ${i + 1}`;
}

/** The channels channel `id` takes signal from: senders, and its devices'
 * sidechain sources. */
function inputs(s: SessionState, id: number): number[] {
  const v = s.tracks.filter((t) => t.sends.some((x) => x.to === id)).map((t) => t.id);
  for (const d of chainOf(s, id)) if (d.sidechain != null) v.push(d.sidechain);
  return v;
}

/** Whether `from`'s signal reaches `to` through sends and sidechains. */
export function feeds(s: SessionState, from: number, to: number): boolean {
  const seen = new Set([to]);
  const stack = [to];
  while (stack.length) {
    for (const i of inputs(s, stack.pop()!)) {
      if (i === from) return true;
      if (!seen.has(i)) {
        seen.add(i);
        stack.push(i);
      }
    }
  }
  return false;
}

/** Whether connecting `from` into `to` (a send, or a sidechain on one of
 * `to`'s devices) would make a loop. */
export function wouldLoop(s: SessionState, from: number, to: number): boolean {
  return from === to || from === MASTER || feeds(s, to, from);
}

/** Where a send level sits on its knob: the volume knob's law, −∞ at the
 * bottom, 0 dB at 75%, +6 dB at the top. */
export function sendFrac(db: number): number {
  if (db <= VOL_MIN) return 0;
  return db >= 0 ? 0.75 + (0.25 * db) / VOL_MAX : 0.75 * Math.pow(10, db / 40);
}
