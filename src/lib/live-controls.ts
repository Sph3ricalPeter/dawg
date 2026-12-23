/**
 * Controls that follow their automation on screen. Each one that is
 * mounted registers here with what it follows and a function that paints a
 * value straight to its own elements. While playing, the shared frame loop
 * works out the automated ones' values from the play clock and paints those
 * that changed, at the display's refresh rate and with no React render;
 * stopped, they show their values at the playhead. Controls scrolled out of
 * view, or in a closed panel, wait until they're seen again.
 */

import type { ControlInfo, Target } from "./api";
import { jumpFrames, targetKey, travelAt, valueOf } from "./automation";
import { controlInfo, curvesNow, ownValue } from "./controls";
import { onFrame } from "./frame-loop";
import { playClock, useSession } from "@/stores/session-store";

type State = ReturnType<typeof useSession.getState>;

/** One control being followed: its key (`targetKey`), what it is, and its
 * own value in real units, which it has where no clip decides. */
export interface Follow {
  key: string;
  info: ControlInfo;
  own: number;
}

/** "own": nothing automates it; "auto": it follows a curve; "held": it was
 * turned by hand and stays there until it's released. */
export type AutoStatus = "own" | "auto" | "held";

export function autoStatus(st: State, key: string): AutoStatus {
  if (!curvesNow(st)?.has(key)) return "own";
  return st.overrides.some((o) => targetKey(o.target) === key) ? "held" : "auto";
}

/** Turning a control by hand: one that is automated is held at `value`
 * (real units). False for one that isn't, whose edit is an ordinary one. */
export function holdIfAutomated(target: Target, value: number): boolean {
  const st = useSession.getState();
  if (autoStatus(st, targetKey(target)) === "own") return false;
  st.hold(target, value);
  return true;
}

/** A control's value now, in real units: by hand, from its curve, or its
 * own. */
export function valueShown(target: Target): number {
  const st = useSession.getState();
  if (!st.session) return 0;
  const info = controlInfo(st.session, target);
  const own = ownValue(st.session, target);
  return info ? valueNow(st, { key: targetKey(target), info, own }, frameNow(st)) : own;
}

/** The timeline frame that controls show their values at. */
function frameNow(st: State, now?: number): number {
  return st.playing && !st.scrubbing ? playClock.read(now) : st.playhead;
}

function valueNow(st: State, f: Follow, t: number): number {
  const clips = curvesNow(st)?.get(f.key);
  if (!clips) return f.own;
  const held = st.overrides.find((o) => targetKey(o.target) === f.key);
  if (held) return held.value;
  const travel = travelAt(clips, t, jumpFrames(st.session?.rate ?? 48_000));
  return travel === null ? f.own : valueOf(f.info, travel);
}

const items = new Set<LiveItem>();

export class LiveItem {
  private follows: Follow[] = [];
  private paint: (values: number[]) => void = () => undefined;
  private el: Element | null = null;
  private shown: number[] | null = null;
  /** It was painted with an automated value, so React's isn't on screen. */
  private touched = false;
  visible = true;

  /** After each render: what to follow and how to paint it. Paints at once,
   * before the browser does, over the values React just rendered. */
  sync(el: Element | null, follows: Follow[], paint: (values: number[]) => void) {
    this.follows = follows;
    this.paint = paint;
    this.shown = null;
    items.add(this);
    if (el !== this.el) {
      if (this.el) seen.unobserve(this.el);
      this.el = el;
      if (el) {
        watched.set(el, this);
        seen.observe(el);
      }
    }
    this.update(useSession.getState(), undefined, true);
  }

  drop() {
    items.delete(this);
    if (this.el) seen.unobserve(this.el);
    this.el = null;
  }

  /** The values as they are now. */
  read(): number[] {
    const st = useSession.getState();
    const t = frameNow(st);
    return this.follows.map((f) => valueNow(st, f, t));
  }

  update(st: State, now?: number, force = false) {
    if (!this.follows.length || (!this.visible && !force)) return;
    const c = curvesNow(st);
    const live = !!c && this.follows.some((f) => c.has(f.key));
    if (!live && !this.touched) return;
    this.touched = live;
    const t = frameNow(st, now);
    const next = this.follows.map((f) => valueNow(st, f, t));
    if (this.shown?.every((v, i) => v === next[i])) return;
    this.shown = next;
    this.paint(next);
  }
}

const watched = new WeakMap<Element, LiveItem>();
const seen = new IntersectionObserver((entries) => {
  for (const e of entries) {
    const item = watched.get(e.target);
    if (item) item.visible = e.isIntersecting;
  }
  wake();
});

let stop: (() => void) | null = null;

/** Runs the loop: every frame while playing, else for the one frame that
 * shows what changed. */
function wake() {
  stop ??= onFrame((now) => {
    const st = useSession.getState();
    for (const item of items) item.update(st, now);
    if (st.playing && !st.scrubbing && curvesNow(st)) return;
    stop?.();
    stop = null;
  });
}

useSession.subscribe((st, was) => {
  if (
    st.session !== was.session ||
    st.draft !== was.draft ||
    st.overrides !== was.overrides ||
    st.playing !== was.playing ||
    st.scrubbing !== was.scrubbing ||
    (st.playhead !== was.playhead && (!st.playing || st.scrubbing))
  ) {
    wake();
  }
});
