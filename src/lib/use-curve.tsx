/** Editing a curve drawn on a clip: an automation clip's, and an audio
 * clip's volume envelope. Both have the same points, tension handles and
 * gestures; what differs is what their values mean and where they're saved. */

import { type RefObject, useState } from "react";
import { bent, curveAt, type CurvePoint, moveStretch, SHAPES, stretchOf, withPoint } from "./automation";
import type { AutoShape } from "./api";
import { TITLE_H } from "./clip-drag";
import { fmtAt } from "./controls";
import { startDrag } from "./drag";
import { clamp } from "./format";
import { snapTo } from "./grid";
import type { MenuAt } from "./popup";
import { snapStep, useSession, type View } from "@/stores/session-store";
import { hideDragTip, showDragTip } from "@/ui/drag-tip";
import { MenuItem, PopMenu } from "@/ui/Menu";

/** The curve's line takes clicks this many pixels away from it. */
const LINE_PX = 4;
/** Narrowest segment, px, that gets a tension handle. */
const HANDLE_MIN_W = 24;
/** A dragged value lands on the default within this, px. */
const VALUE_SNAP_PX = 6;
/** A point keeps its time until it's dragged this far sideways, px. */
const HOLD_X_PX = 3;
/** How long after a click adds a point the second click of a double-click
 * may come: it leaves that point as it is. */
const JUST_ADDED_MS = 600;

const RANGE_HINT = "Drag to move this stretch up or down (Alt skips the snap to the default) · click to add a point";

const store = useSession.getState;

/** The point the last click added, and when. */
let added: { clip: number; when: number } | null = null;
const justAdded = (clip: number) => added?.clip === clip && performance.now() - added.when < JUST_ADDED_MS;

/** A curve on its clip. Its frames are the curve's own: an automation
 * curve's, or the source's for an envelope. */
export interface Curve {
  clip: number;
  /** Timeline frame of curve frame `offset`, and timeline frames per curve
   * frame. */
  start: number;
  offset: number;
  stretch: number;
  /** The last curve frame that shows. */
  end: number;
  /** None is a flat line at `rest`. */
  points: CurvePoint[];
  /** The value at the top; the bottom is 0. */
  top: number;
  /** What a double-click on a point resets it to. */
  rest: number;
  /** As `curveAt` takes it. */
  slope: number;
  /** The clip's element: where it starts, px in the lane, and the size of
   * the part under its title. `pad` px stay free above and below. */
  body: RefObject<HTMLDivElement | null>;
  left: number;
  w: number;
  h: number;
  pad: number;
  view: View;
  /** Timeline frame for a pointer x. */
  toFrame: (clientX: number) => number;
  /** Points show and the line takes clicks. */
  editing: boolean;
  selected: boolean;
  /** The selected point, marked. */
  picked?: number | null;
  onPick?: (index: number) => void;
  /** A value in real units. */
  text: (v: number) => string;
  /** The status bar's hint for the clip, and for a point at value `v`. */
  hint: string;
  pointHint: (v: number) => string;
  /** Shows the curve while it's dragged; `store.commit` ends it. */
  draft: (points: CurvePoint[]) => void;
  save: (points: CurvePoint[]) => Promise<boolean>;
  /** Deletes a point. */
  remove: (index: number) => void;
}

/** The handlers and elements of a curve's editor. Layer the handles under
 * the clip's other grips and the dots over them. */
export function useCurve(c: Curve) {
  const range = useSession((s) => s.range);
  const rate = useSession((s) => s.session?.rate ?? 48_000);
  const [menu, setMenu] = useState<{ at: MenuAt; segment: number } | null>(null);

  const { slope, rest, top, w } = c;
  const blank = c.points.length === 0;
  const flat = (at: number): CurvePoint => ({ at, value: rest, tension: 0, shape: "curve", steps: 4 });
  const points = blank ? [flat(c.offset), flat(Math.max(c.offset + 1, c.end))] : c.points;

  /** Curve frames per px, and the one at the element's left edge. */
  const fpp = c.view.fpp / c.stretch;
  const f0 = c.offset + (c.view.start + c.left * c.view.fpp - c.start) / c.stretch;
  /** Px a value of 1 is high. */
  const unit = (c.h - 2 * c.pad) / top;
  const yOf = (v: number) => c.pad + (top - v) * unit;
  const xOf = (at: number) => (at - f0) / fpp;
  const timeOf = (at: number) => c.start + (at - c.offset) * c.stretch;
  const frameOf = (time: number) => c.offset + (time - c.start) / c.stretch;
  /** The readout beside a point or handle. */
  const tip = (at: number, v: number, extra = "") => {
    const r = c.body.current?.getBoundingClientRect();
    if (r) showDragTip(r.left + xOf(at), r.top + TITLE_H + yOf(v), `${fmtAt(timeOf(at))} · ${c.text(v)}${extra}`);
  };
  /** The curve frame at a pointer. */
  const pointerFrame = (clientX: number) => clamp(Math.round(frameOf(c.toFrame(clientX))), c.offset, c.end);
  const inRange = (clientX: number) => {
    if (!range) return false;
    const t = c.toFrame(clientX);
    return t >= range.a && t <= range.b;
  };

  const onLine = (clientX: number, clientY: number) => {
    if (!c.editing || !c.body.current) return false;
    const r = c.body.current.getBoundingClientRect();
    const mx = clientX - r.left;
    const my = clientY - r.top - TITLE_H;
    if (my < -LINE_PX) return false;
    const y = (x: number) => yOf(curveAt(points, f0 + x * fpp, slope));
    for (let d = -LINE_PX; d < LINE_PX; d++) {
      const a = y(mx + d);
      const b = y(mx + d + 1);
      // Up a jump the line is upright: anywhere along it counts.
      const off = my < Math.min(a, b) ? Math.min(a, b) - my : my > Math.max(a, b) ? my - Math.max(a, b) : 0;
      if (Math.hypot(d + 0.5, off) <= LINE_PX) return true;
    }
    return false;
  };

  const selectClip = () => {
    if (!c.selected || store().selected.length > 1) store().select(c.clip);
  };

  /** Drags point `i` of `pts`; `isNew` when the press just added it. */
  const dragPoint = (e: React.PointerEvent, pts: CurvePoint[], i: number, isNew: boolean) => {
    if (e.button !== 0) return;
    const p = pts[i];
    selectClip();
    c.onPick?.(i);
    const lo = Math.max(c.offset, i > 0 ? pts[i - 1].at + 1 : 0);
    const hi = Math.min(c.end, i < pts.length - 1 ? pts[i + 1].at - 1 : Infinity);
    let sideways = false;
    const put = (at: number, value: number) => {
      const next = pts.slice();
      next[i] = { ...p, at, value };
      c.draft(next);
      if (isNew) added = { clip: c.clip, when: performance.now() };
      tip(at, value);
    };
    if (isNew) put(p.at, p.value);
    else tip(p.at, p.value);
    startDrag(e, {
      slop: 2,
      move: (dx, dy, ev) => {
        sideways ||= Math.abs(dx) > HOLD_X_PX;
        let at = p.at;
        if (sideways) {
          const t = timeOf(p.at) + dx * c.view.fpp;
          at = Math.round(clamp(frameOf(ev.altKey ? t : snapTo(t, snapStep())), lo, Math.max(lo, hi)));
        }
        let value = clamp(p.value - dy / unit, 0, top);
        if (!ev.altKey && Math.abs(value - rest) * unit < VALUE_SNAP_PX) value = rest;
        put(at, value);
      },
      end: (moved) => {
        hideDragTip();
        if (moved || isNew) void store().commit();
      },
    });
  };

  /** Adds a point on the line, at `value` if given, and selects it. */
  const addPoint = (at: number, value?: number) => {
    const r = withPoint(points, at, slope);
    const next = r.points.slice();
    if (value !== undefined) next[r.index] = { ...next[r.index], value };
    else if (!blank && r.points === points) return c.onPick?.(r.index);
    added = { clip: c.clip, when: performance.now() };
    void c.save(next).then((ok) => ok && c.onPick?.(r.index));
  };

  /** A press on the line inside the ruler's range: a drag moves the stretch
   * of the curve in it up or down, a click adds a point as elsewhere. */
  const dragStretch = (e: React.PointerEvent, s: NonNullable<ReturnType<typeof stretchOf>>) => {
    selectClip();
    const at = pointerFrame(e.clientX);
    const v0 = curveAt(points, at, slope);
    let going = false;
    startDrag(e, {
      slop: 2,
      move: (_dx, dy, ev) => {
        going ||= Math.abs(dy) >= 2;
        if (!going) return;
        let d = -dy / unit;
        if (!ev.altKey && Math.abs(v0 + d - rest) * unit < VALUE_SNAP_PX) d = rest - v0;
        // Back where it was, it leaves no corners behind.
        c.draft(d === 0 ? c.points : moveStretch(s, d, top));
        tip(at, clamp(v0 + d, 0, top));
      },
      end: () => {
        hideDragTip();
        if (going) void store().commit();
        else addPoint(at);
      },
    });
  };

  /** A press on the clip, if it's on the line: true when it was. */
  const press = (e: React.PointerEvent) => {
    if (e.button !== 0 || !onLine(e.clientX, e.clientY)) return false;
    if (range && inRange(e.clientX)) {
      const s = stretchOf(points, frameOf(range.a), frameOf(range.b), { lo: c.offset, hi: c.end, rate: rate / c.stretch, slope });
      if (s) {
        c.onPick?.(-1);
        dragStretch(e, s);
        return true;
      }
    }
    const r = withPoint(points, pointerFrame(e.clientX), slope);
    dragPoint(e, r.points, r.index, blank || r.points !== points);
    return true;
  };

  /** A double-click on the clip adds a point where it is. */
  const double = (e: React.MouseEvent) => {
    if (!c.editing || justAdded(c.clip) || (e.target as HTMLElement).closest(".ct, .edge, .ep, .th2")) return;
    const y = e.clientY - c.body.current!.getBoundingClientRect().top - TITLE_H;
    addPoint(pointerFrame(e.clientX), clamp(top - (y - c.pad) / unit, 0, top));
  };

  /** The cursor, and in a range the status bar, name what a press would
   * do. */
  const hover = (e: React.PointerEvent) => {
    const el = e.currentTarget as HTMLElement;
    if (e.buttons || e.target !== el) return;
    const on = onLine(e.clientX, e.clientY);
    const stretch = on && inRange(e.clientX);
    el.style.cursor = stretch ? "ns-resize" : on ? "crosshair" : "";
    const hint = stretch ? RANGE_HINT : c.hint;
    if (el.dataset.hint !== hint) {
      el.dataset.hint = hint;
      // The status bar reads the hint as the mouse comes over something.
      el.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    }
  };

  /** Bends the segment after point `i`. */
  const onHandle = (i: number) => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    const mid = (points[i].at + points[i + 1].at) / 2;
    const show = (next: CurvePoint[]) => tip(mid, curveAt(next, mid, slope), next[i].shape === "stairs" ? ` · ${next[i].steps} steps` : "");
    show(points);
    startDrag(e, {
      slop: 1,
      move: (_dx, dy) => {
        if (points[i].shape === "hold") return;
        const next = points.slice();
        next[i] = bent(points, i, -dy, unit);
        c.draft(next);
        show(next);
      },
      end: (moved) => {
        hideDragTip();
        if (moved) void store().commit();
      },
    });
  };
  const shapeTo = (i: number, shape: AutoShape) => void c.save(points.map((p, k) => (k === i ? { ...p, shape, tension: 0, mirrored: undefined } : p)));

  const showing = c.editing && !blank && w > 0;
  const handles =
    showing &&
    c.selected &&
    points.slice(0, -1).map((p, i) => {
      const mid = (p.at + points[i + 1].at) / 2;
      const x = xOf(mid);
      if ((points[i + 1].at - p.at) / fpp < HANDLE_MIN_W || x < 0 || x > w) return null;
      return (
        <div
          key={i}
          className="th2"
          style={{ left: x, top: TITLE_H + yOf(curveAt(points, mid, slope)) }}
          onPointerDown={onHandle(i)}
          onDoubleClick={(e) => {
            e.stopPropagation();
            if (p.shape !== "curve" || p.tension) shapeTo(i, "curve");
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            setMenu({ at: { x: e.clientX, y: e.clientY }, segment: i });
          }}
          data-hint={`${p.shape === "stairs" ? "Drag up for more steps, down for fewer" : p.shape === "hold" ? "Hold: it jumps at the next point" : "Drag up or down to bend"} · right-click for the shape · double-click makes it straight`}
        />
      );
    });

  const dots =
    showing &&
    points.map((p, i) =>
      p.at < c.offset || p.at > c.end ? null : (
        <div
          key={i}
          className={`ep${c.picked === i ? " on" : ""}`}
          style={{ left: clamp(xOf(p.at), 3, Math.max(3, w - 3)), top: TITLE_H + yOf(p.value) }}
          onPointerDown={(e) => {
            if (e.ctrlKey || e.metaKey || e.shiftKey) return;
            dragPoint(e, points, i, false);
          }}
          onDoubleClick={(e) => {
            e.stopPropagation();
            if (!justAdded(c.clip) && p.value !== rest) void c.save(points.map((q, k) => (k === i ? { ...q, value: rest } : q)));
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            c.remove(i);
          }}
          data-hint={c.pointHint(p.value)}
        />
      ),
    );

  const shapes = menu && (
    <PopMenu at={menu.at} title="Shape" onClose={() => setMenu(null)}>
      {SHAPES.map((s) => (
        <MenuItem
          key={s.shape}
          label={s.name}
          hint={s.hint}
          checked={points[menu.segment]?.shape === s.shape}
          radio
          close={() => setMenu(null)}
          run={() => shapeTo(menu.segment, s.shape)}
        />
      ))}
    </PopMenu>
  );

  return { press, double, hover, handles, dots, menu: shapes };
}
