import { create } from "zustand";
import type { Target } from "@/lib/api";
import type { MenuAt } from "@/lib/popup";

/** A menu over a control or the timeline that isn't tied to one component:
 * a control's automation menu, or the picker of a control for a new clip
 * or for one that exists. */
export type ControlMenuState =
  | { kind: "control"; target: Target; at: MenuAt }
  /** `channel` is the one whose controls it opens on. */
  | { kind: "pick"; title: string; channel: number | null; at: MenuAt; pick: (target: Target) => void };

export const useControlMenu = create<{ menu: ControlMenuState | null }>(() => ({ menu: null }));

export function openControlMenu(menu: ControlMenuState | null) {
  useControlMenu.setState({ menu });
}
