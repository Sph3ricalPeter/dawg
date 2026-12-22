import type { ReactNode } from "react";
import type { DeviceKind, DeviceParams, DeviceState } from "@/lib/api";

/** A device of one kind, as it sits in a chain. */
export type DeviceOf<K extends DeviceKind> = Extract<DeviceState, { kind: K }>;

/** One kind's settings, without the tag. */
export type ParamsFor<K extends DeviceKind> = Omit<Extract<DeviceParams, { kind: K }>, "kind">;

/** Everything the UI knows about one kind of device. Each kind is a file
 * in this folder exporting one of these, listed in `index.ts`: menus, the
 * card's title and body, defaults and the sidechain picker all come from
 * it. The engine's half is `crates/dawg-core/src/fx`. */
export interface DeviceDef<K extends DeviceKind = DeviceKind> {
  kind: K;
  /** "Limiter" */
  name: string;
  /** What it is for, in the Add device menu. */
  hint: string;
  /** A new device's settings, as the engine's `Default`. */
  defaults: ParamsFor<K>;
  /** Whether these settings change the sound, as the engine's `active`. */
  active: (d: DeviceOf<K>) => boolean;
  /** For a device with a second input: the hint on its "Sidechain" button. */
  sidechain?: string;
  /** The card's controls. `color` is the channel's; `listen` is true on
   * the one device the analyser is tapping. */
  Body: (props: { device: DeviceOf<K>; color: string; listen: boolean }) => ReactNode;
}
