/* Drag-to-reorder for a row of elements (mixer strips, timeline tracks):
 * the dragged one follows the pointer, the others slide aside, and the
 * panel scrolls when held near its edge. The element positions are set
 * from the shared frame loop, so it moves at the monitor's refresh rate.
 * A drop leaves everything where the slide put it until the new order
 * renders; then `settleReorder` drops the transforms without animating. */
import { startDrag } from "./drag";
import { onFrame } from "./frame-loop";

/** How long the others take to slide aside; matches `.reorder > .ritem`. */
export const REORDER_MS = 140;

/** Containers whose drop is waiting for the new order to render. */
const pending = new WeakSet<HTMLElement>();

export interface ReorderOptions {
  /** The elements in their order; all direct children of `container`. */
  items: HTMLElement[];
  from: number;
  axis: "x" | "y";
  container: HTMLElement;
  /** The element that scrolls along `axis`. */
  scroller: HTMLElement;
  /** Once the press becomes a drag. */
  onStart?: () => void;
  /** Applies the move to `to`, the dragged item's new place among `items`.
   * Resolves false if it didn't happen, and the items slide back. */
  onDrop: (to: number) => Promise<boolean>;
  /** After the items are back in place, whether dropped or not. */
  onEnd?: () => void;
}

export function isReorderPending(c: HTMLElement | null): boolean {
  return !!c && pending.has(c);
}

/** Clears a reorder's transforms: animated back, or at once (after the new
 * order has rendered, when the items already sit where they were moved). */
export function settleReorder(c: HTMLElement | null, animate: boolean, onEnd?: () => void): void {
  if (!c) return;
  pending.delete(c);
  if (!animate) c.classList.add("settle");
  c.querySelectorAll<HTMLElement>(":scope > .ritem").forEach((x) => {
    x.classList.remove("lifted");
    x.style.transform = "";
  });
  const done = () => {
    c.classList.remove("reorder", "settle");
    c.querySelectorAll<HTMLElement>(":scope > .ritem").forEach((x) => x.classList.remove("ritem"));
    onEnd?.();
  };
  if (animate) window.setTimeout(done, REORDER_MS);
  else {
    void c.offsetWidth;
    done();
  }
}

const ends = new WeakMap<HTMLElement, (() => void) | undefined>();

/** Calls `settleReorder` for a container once its new order has rendered,
 * if a drop is waiting on it. */
export function settleDropped(c: HTMLElement | null): void {
  if (c && pending.has(c)) settleReorder(c, false, ends.get(c));
}

export function startReorder(e: React.PointerEvent, o: ReorderOptions): void {
  const { items, from, container: c, scroller: sc } = o;
  if (pending.has(c) || from < 0 || items.length < 2) return;
  const y = o.axis === "y";
  const me = items[from];
  const box = (el: HTMLElement) => {
    const r = el.getBoundingClientRect();
    return y ? [r.top, r.height] : [r.left, r.width];
  };
  const pos = items.map(box);
  const n = items.length;
  // The space the dragged item takes, gap included, which the others close.
  const span = from < n - 1 ? pos[from + 1][0] - pos[from][0] : pos[from][0] + pos[from][1] - (pos[from - 1][0] + pos[from - 1][1]) + pos[from][1];
  const p0 = y ? e.clientY : e.clientX;
  const scrollPos = () => (y ? sc.scrollTop : sc.scrollLeft);
  const scroll0 = scrollPos();
  const min = pos[0][0] - pos[from][0];
  const max = pos[n - 1][0] + pos[n - 1][1] - (pos[from][0] + pos[from][1]);
  let p = p0;
  let to = from;
  let stop: (() => void) | null = null;
  // Where the dragged item ends up when it lands at `to`.
  const slot = (t: number) => (t > from ? pos[t][0] + pos[t][1] - (pos[from][0] + pos[from][1]) : pos[t][0] - pos[from][0]);

  const frame = (dt: number) => {
    const r = sc.getBoundingClientRect();
    const [lo, hi] = y ? [r.top, r.bottom] : [r.left, r.right];
    const edge = 36;
    const v = p < lo + edge ? p - (lo + edge) : p > hi - edge ? p - (hi - edge) : 0;
    if (v) {
      const d = Math.max(-edge, Math.min(edge, v)) * 18 * dt;
      if (y) sc.scrollTop += d;
      else sc.scrollLeft += d;
    }
    const at = Math.max(min, Math.min(max, p - p0 + scrollPos() - scroll0));
    // Its leading edge past another's middle takes that one's place. (Middle
    // to middle, a taller item could never reach the first or last place.)
    const lead = pos[from][0] + at;
    const trail = lead + pos[from][1];
    to = from;
    for (let i = from + 1; i < n; i++) if (trail > pos[i][0] + pos[i][1] / 2) to = i;
    for (let i = from - 1; i >= 0; i--) if (lead < pos[i][0] + pos[i][1] / 2) to = i;
    const t = (d: number) => (d ? `translate${y ? "Y" : "X"}(${d}px)` : "");
    me.style.transform = t(at);
    items.forEach((x, i) => {
      if (i === from) return;
      const shift = from < to && i > from && i <= to ? -span : to < from && i >= to && i < from ? span : 0;
      x.style.transform = t(shift);
    });
  };

  startDrag(e, {
    move: (_dx, _dy, ev) => {
      p = y ? ev.clientY : ev.clientX;
      if (stop) return;
      items.forEach((x) => x.classList.add("ritem"));
      c.classList.add("reorder");
      me.classList.add("lifted");
      o.onStart?.();
      stop = onFrame((_, dt) => frame(dt));
    },
    end: (moved) => {
      stop?.();
      if (!moved) return;
      if (to === from) return settleReorder(c, true, o.onEnd);
      // Settles into its slot while the move is applied.
      me.classList.remove("lifted");
      me.style.transform = `translate${y ? "Y" : "X"}(${slot(to)}px)`;
      pending.add(c);
      ends.set(c, o.onEnd);
      void o.onDrop(to).then((ok) => {
        if (!ok && pending.has(c)) settleReorder(c, true, o.onEnd);
        // In case the new order never renders (the panel closed, say).
        else if (ok) window.setTimeout(() => settleDropped(c), 500);
      });
    },
  });
}
