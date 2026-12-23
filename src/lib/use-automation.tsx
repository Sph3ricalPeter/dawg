import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { MASTER, type Target } from "./api";
import { targetKey } from "./automation";
import { showAutomation } from "./automate";
import { controlInfo } from "./controls";
import { fmtDb } from "./format";
import { volKnobFrac } from "./knob";
import { autoStatus, type AutoStatus, type Follow, holdIfAutomated, LiveItem } from "./live-controls";
import { openControlMenu } from "@/stores/control-menu";
import { useSession } from "@/stores/session-store";
import { setText, turnKnob } from "@/ui/knob-shape";
import { AutoMark } from "@/ui/AutoMark";
import type { Live } from "@/ui/live";

/** Paints several controls' values onto what draws them all (the Filter's
 * curve), as `useAutomation` does one's. */
export function useFollow(follows: { target: Target; own: number }[], paint: (values: number[]) => void, el: () => Element | null) {
  const [item] = useState(() => new LiveItem());
  useLayoutEffect(() => {
    const s = useSession.getState().session;
    const list = follows.map(({ target, own }) => {
      const info = s && controlInfo(s, target);
      return info && { key: targetKey(target), info, own };
    });
    item.sync(el(), list.every((f): f is Follow => !!f) ? list : [], paint);
  });
  useLayoutEffect(() => () => item.drop(), [item]);
  return item;
}

export interface Automation extends Live {
  status: AutoStatus;
  /** Turning an automated control: holds it at `v`. False when nothing
   * automates it, and the edit is an ordinary one (`holdIfAutomated`). */
  hold: (v: number) => boolean;
}

/**
 * What a control needs to be automated: its right-click menu, its mark, and
 * following its curve on screen. `own` is its own value in real units (as
 * `ControlInfo` counts them) and `paint` puts a value on its elements,
 * inside `el`, without React. `target` null: it can't be automated.
 */
export function useAutomation(target: Target | null, own: number, name: string, paint: (v: number, el: HTMLElement) => void): Automation {
  const info = useSession((s) => (target && s.session ? controlInfo(s.session, target) : null));
  const key = target && info ? targetKey(target) : null;
  const status = useSession((s) => (key ? autoStatus(s, key) : "own"));
  const el = useRef<HTMLElement | null>(null);
  const item = useFollow(
    target && info ? [{ target, own }] : [],
    ([v]) => {
      if (el.current) paint(v, el.current);
    },
    () => el.current,
  );
  const attach = useCallback((e: HTMLElement | null) => {
    el.current = e;
  }, []);
  return {
    status,
    attach,
    read: () => (key ? item.read()[0] : own),
    hold: (v) => !!target && !!key && holdIfAutomated(target, v),
    onContextMenu: (e) => {
      if (!target || !info) return;
      e.preventDefault();
      e.stopPropagation();
      openControlMenu({ kind: "control", target, at: { x: e.clientX, y: e.clientY } });
    },
    mark:
      target && status !== "own" ? (
        <AutoMark
          held={status === "held"}
          name={name}
          onClick={() => (status === "held" ? void useSession.getState().release(target) : showAutomation(target))}
        />
      ) : null,
    hint: (text) =>
      status === "held"
        ? `${name} is held by hand: Back to automation resumes the curve (click its mark, or right-click)`
        : status === "auto"
          ? `${name} follows its automation · turn it to hold it by hand · right-click for its automation`
          : key
            ? `${text} · right-click to automate`
            : text,
  };
}

/** A channel's volume, for the shared `Volume` control. The knob's travel
 * ends at +6 dB, as it does by hand; a curve or a typed level above that
 * leaves it at the end, and the readout tells the level. */
export function useVolumeAutomation(channel: number, db: number): Automation {
  return useAutomation({ type: "volume", channel }, db, channel === MASTER ? "Master volume" : "Volume", (v, el) => {
    turnKnob(el.querySelector<SVGSVGElement>(".vk > svg"), volKnobFrac(v));
    setText(el.querySelector(".vv"), fmtDb(v, false));
  });
}

/** A track's pan knob. */
export function usePanAutomation(channel: number, pan: number): Automation {
  return useAutomation({ type: "pan", channel }, pan, "Pan", (v, el) => turnKnob(el.querySelector("svg"), v, true));
}
