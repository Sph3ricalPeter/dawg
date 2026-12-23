/**
 * The device kinds the UI knows, in menu order. Adding one: its params in
 * `lib/api.ts`'s `DeviceParams`, a file here exporting its `DeviceDef`, and
 * a line in `DEFS`. The engine's half is a file in
 * `crates/dawg-core/src/fx` and a line in `device.rs`.
 */

import type { DeviceKind, DeviceParams, DeviceState } from "@/lib/api";
import { compressor } from "./compressor";
import { delay } from "./delay";
import { eq } from "./eq";
import { filter } from "./filter";
import { limiter } from "./limiter";
import { reverb } from "./reverb";
import type { DeviceDef } from "./types";
import { utility } from "./utility";

const DEFS: { [K in DeviceKind]: DeviceDef<K> } = { eq, filter, compressor, limiter, reverb, delay, utility };

/** Every kind, in the order menus list them. */
export const DEVICE_KINDS = Object.keys(DEFS) as DeviceKind[];

/** What the UI knows about `kind`. */
export function deviceDef(kind: DeviceKind): DeviceDef {
  return DEFS[kind] as unknown as DeviceDef;
}

/** Each device's name in a chain: "EQ", then "EQ 2" for a second one. */
export function deviceNames(chain: DeviceState[]): string[] {
  return chain.map((d, i) => {
    const n = chain.slice(0, i).filter((x) => x.kind === d.kind).length;
    const name = deviceDef(d.kind).name;
    return n ? `${name} ${n + 1}` : name;
  });
}

/** Default settings for a new device, as `DeviceParams::default_for`. */
export function defaultParams(kind: DeviceKind): DeviceParams {
  return { kind, ...deviceDef(kind).defaults } as DeviceParams;
}

/** Whether the device changes the sound, as `Device::active`. */
export function deviceActive(d: DeviceState): boolean {
  return d.on && deviceDef(d.kind).active(d);
}

export type { DeviceDef, DeviceOf, ParamsFor } from "./types";
