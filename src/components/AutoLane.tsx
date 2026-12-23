import { useLayoutEffect, useRef, useState } from "react";
import type { AutoClipState, AutoLaneState, AutoPoint, AutoShape } from "@/lib/api";
import { bent, curveAt, jumpFrames, SHAPES, targetKey, trimmed, valueOf, withPoint } from "@/lib/automation";
import { automateAt } from "@/lib/automate";
import { CANVAS_STEP, dragClips, EDGE, fitCanvas, shade, startMarquee, TITLE_H } from "@/lib/clip-drag";
import { channelColor, controlInfo, defaultTravel, fmtAt, fmtControl, targetChannel } from "@/lib/controls";
import { startDrag } from "@/lib/drag";
import { clamp } from "@/lib/format";
import { snapTo } from "@/lib/grid";
import { useLaneSize } from "@/lib/lane-size";
import type { MenuAt } from "@/lib/popup";
import { openControlMenu } from "@/stores/control-menu";
import { snapStep, useSession, type View } from "@/stores/session-store";
import { PowerButton } from "@/ui/Button";
import { hideDragTip, showDragTip } from "@/ui/drag-tip";
import { MenuItem, PopMenu } from "@/ui/Menu";
import { alpha, token } from "@/ui/tokens";
import { Grid } from "./Grid";
import { Playhead } from "./Playhead";

/** The curve's line takes clicks this many pixels away from it. */
const LINE_PX = 4;
/** Room above the top of the travel and below its bottom, so the line and
 * its points stay whole at the ends. */
const PAD = 3;
/** Narrowest segment, px, that gets a tension handle. */
const HANDLE_MIN_W = 24;
/** A dragged point lands on the control's default within this, px. */
const VALUE_SNAP_PX = 6;
/** A point keeps its time until it's dragged this far sideways, px. */
const HOLD_X_PX = 3;
/** How long after a click adds a point the second click of a double-click
 * may come: it leaves that point as it is. */
const JUST_ADDED_MS = 600;

const store = useSession.getState;

/** The point the last click added, and when. */
let added: { clip: number; at: number; when: number } | null = null;
const justAdded = (clip: number) => added?.clip === clip && performance.now() - added.when < JUST_ADDED_MS;

/** Draws a clip's curve, `w` px of it from the clip-relative px `x0`. `val`
 * is its travel at a px. */
function drawCurve(
  canvas: HTMLCanvasElement,
  w: number,
  h: number,
  val: (x: number) => number,
  corners: number[],
  rest: number | null,
  color: string,
) {
  const x = fitCanvas(canvas, Math.ceil(w / CANVAS_STEP) * CANVAS_STEP, h);
  if (!x) return;
  const y = (v: number) => PAD + (1 - v) * (h - 2 * PAD);
  if (rest !== null) {
    x.fillStyle = alpha("--white", 0.16);
    x.fillRect(0, Math.round(y(rest)), w, 1);
  }
  x.beginPath();
  let k = 0;
  for (let i = 0; i <= w; i++) {
    // Points between two columns are corners of the line too.
    for (; k < corners.length && corners[k] < i; k++) x.lineTo(corners[k], y(val(corners[k])));
    if (i === 0) x.moveTo(0, y(val(0)));
    else x.lineTo(i, y(val(i)));
  }
  x.strokeStyle = token("--env");
  x.lineWidth = 1.5;
  x.lineJoin = "round";
  x.stroke();
  x.lineTo(w, h);
  x.lineTo(0, h);
  x.closePath();
  x.globalAlpha = 0.16;
  x.fillStyle = color;
  x.fill();
  x.globalAlpha = 1;
}

function AutoClipView({
  clip,
  lane,
  height,
  view,
  width,
  selected,
  toFrame,
}: {
  clip: AutoClipState;
  lane: AutoLaneState;
  height: number;
  view: View;
  width: number;
  selected: boolean;
  /** Timeline frame for a pointer x. */
  toFrame: (clientX: number) => number;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const body = useRef<HTMLDivElement>(null);
  const envEdit = useSession((s) => s.envEdit);
  const slope = useSession((s) => jumpFrames(s.session?.rate ?? 48_000));
  const color = useSession((s) => (s.session ? channelColor(s.session, targetChannel(s.session, clip.target)) : ""));
  const info = useSession((s) => (s.session ? controlInfo(s.session, clip.target) : null));
  const rest = useSession((s) => (s.session ? defaultTravel(s.session, clip.target) : 0));
  const picked = useSession((s) => (s.autoPoint?.clip === clip.id ? s.autoPoint.index : null));
  const [menu, setMenu] = useState<{ at: MenuAt; segment: number } | null>(null);

  const px = (f: number) => (f - view.start) / view.fpp;
  const x0 = px(clip.start);
  const x1 = px(clip.start + clip.length);
  // Keep the element a sane size when zoomed far in.
  const left = Math.max(x0, -EDGE - 2);
  const right = Math.min(x1, width + EDGE + 2);
  const w = Math.max(0, Math.round(right - left));
  const h = Math.max(8, height - TITLE_H - 5);
  // Curve frame at the element's left edge.
  const f0 = clip.offset + view.start + left * view.fpp - clip.start;
  const { points } = clip;

  useLayoutEffect(() => {
    if (!canvas.current || w <= 0) return;
    const val = (x: number) => curveAt(points, f0 + x * view.fpp, slope);
    const corners = points.map((p) => (p.at - f0) / view.fpp).filter((x) => x > 0 && x < w);
    drawCurve(canvas.current, w, h, val, corners, rest, color);
  }, [w, h, points, f0, view.fpp, slope, rest, color]);

  if (w <= 0) return null;

  const yOf = (v: number) => PAD + (1 - v) * (h - 2 * PAD);
  const xOf = (at: number) => (at - f0) / view.fpp;
  const valueText = (v: number) => (info ? fmtControl(info, valueOf(info, v)) : "");
  /** The readout beside a point or handle of the curve. */
  const tip = (at: number, v: number, extra = "") => {
    const r = body.current?.getBoundingClientRect();
    if (r) showDragTip(r.left + xOf(at), r.top + TITLE_H + yOf(v), `${fmtAt(clip.start + at - clip.offset)} · ${valueText(v)}${extra}`);
  };
  const send = (next: AutoPoint[]) =>
    store().drag({ type: "set_automation", clip: clip.id, points: next }, { kind: "auto", autos: [{ lane: lane.id, clip: { ...clip, points: next } }] });
  const setPoints = (next: AutoPoint[]) => void store().apply({ type: "set_automation", clip: clip.id, points: next });
  /** Curve frame and distance from the line, px, at a pointer. */
  const curveFrame = (clientX: number) => clamp(Math.round(clip.offset + toFrame(clientX) - clip.start), clip.offset, clip.offset + clip.length);
  const onLine = (clientX: number, clientY: number) => {
    const r = body.current!.getBoundingClientRect();
    const mx = clientX - r.left;
    const my = clientY - r.top - TITLE_H;
    if (my < -LINE_PX) return false;
    const y = (x: number) => yOf(curveAt(points, f0 + x * view.fpp, slope));
    for (let d = -LINE_PX; d < LINE_PX; d++) {
      const a = y(mx + d);
      const b = y(mx + d + 1);
      // Up a jump the line is upright: anywhere along it counts.
      const off = my < Math.min(a, b) ? Math.min(a, b) - my : my > Math.max(a, b) ? my - Math.max(a, b) : 0;
      if (Math.hypot(d + 0.5, off) <= LINE_PX) return true;
    }
    return false;
  };

  /** Drags point `i` of `pts`; `isNew` when the press just added it. */
  const dragPoint = (e: React.PointerEvent, pts: AutoPoint[], i: number, isNew: boolean) => {
    if (e.button !== 0) return;
    const p = pts[i];
    if (!selected || store().selected.length > 1) store().select(clip.id);
    store().selectPoint({ clip: clip.id, index: i });
    const lo = Math.max(clip.offset, i > 0 ? pts[i - 1].at + 1 : 0);
    const hi = Math.min(clip.offset + clip.length, i < pts.length - 1 ? pts[i + 1].at - 1 : Infinity);
    let sideways = false;
    const put = (at: number, value: number) => {
      const next = pts.slice();
      next[i] = { ...p, at, value };
      send(next);
      if (isNew) added = { clip: clip.id, at, when: performance.now() };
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
          const t = clip.start + p.at - clip.offset + dx * view.fpp;
          at = clip.offset + (ev.altKey ? t : snapTo(t, snapStep())) - clip.start;
          at = Math.round(clamp(at, lo, Math.max(lo, hi)));
        }
        let value = clamp(p.value - dy / (h - 2 * PAD), 0, 1);
        if (!ev.altKey && Math.abs(value - rest) * (h - 2 * PAD) < VALUE_SNAP_PX) value = rest;
        put(at, value);
      },
      end: (moved) => {
        hideDragTip();
        if (moved || isNew) void store().commit();
      },
    });
  };

  const onBody = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    if (e.ctrlKey || e.metaKey || e.shiftKey) {
      // As on audio: a drag draws a marquee that adds, a click toggles.
      startMarquee(e, true, () => store().select(clip.id, true));
      return;
    }
    const title = (e.target as HTMLElement).closest(".ct");
    if (!title && envEdit && onLine(e.clientX, e.clientY)) {
      const r = withPoint(points, curveFrame(e.clientX), slope);
      dragPoint(e, r.points, r.index, r.points !== points);
      return;
    }
    store().selectPoint(null);
    dragClips(e, { id: clip.id, start: clip.start, len: clip.length, lane: lane.id });
  };

  /** A double-click on the body adds a point where it is. */
  const onDouble = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!envEdit || justAdded(clip.id) || (e.target as HTMLElement).closest(".ct, .edge, .ep, .th2")) return;
    const y = e.clientY - body.current!.getBoundingClientRect().top - TITLE_H;
    const r = withPoint(points, curveFrame(e.clientX), slope);
    const next = r.points.slice();
    next[r.index] = { ...next[r.index], value: clamp(1 - (y - PAD) / (h - 2 * PAD), 0, 1) };
    void store()
      .apply({ type: "set_automation", clip: clip.id, points: next })
      .then((ok) => ok && store().selectPoint({ clip: clip.id, index: r.index }));
  };

  /** The cursor names what a press would do. */
  const onHover = (e: React.PointerEvent) => {
    const el = body.current;
    if (!el || e.buttons || e.target !== el) return;
    el.style.cursor = envEdit && onLine(e.clientX, e.clientY) ? "crosshair" : "";
  };

  const onEdge = (side: "l" | "r") => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    store().select(clip.id);
    store().selectPoint(null);
    const step = snapStep();
    const end0 = clip.start + clip.length;
    startDrag(e, {
      move: (dx, _dy, ev) => {
        const edge = side === "l" ? clip.start : end0;
        let to = Math.max(0, Math.round(edge + dx * view.fpp));
        if (step && !ev.altKey) to = snapTo(to, step);
        const next = side === "l" ? trimmed(clip, to, end0, lane.clips) : trimmed(clip, clip.start, to, lane.clips);
        store().drag(
          { type: "trim_automation", clip: clip.id, start: next.start, length: next.length },
          { kind: "auto", autos: [{ lane: lane.id, clip: next }] },
        );
      },
      end: (moved) => {
        if (moved) void store().commit();
      },
    });
  };

  const deletePoint = (i: number) => {
    if (points.length < 2) store().showToast("A curve keeps at least one point: delete the clip instead");
    else setPoints(points.filter((_, k) => k !== i));
  };

  /** Bends the segment after point `i`. */
  const onHandle = (i: number) => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    const mid = (points[i].at + points[i + 1].at) / 2;
    const show = (next: AutoPoint[]) => tip(mid, curveAt(next, mid, slope), next[i].shape === "stairs" ? ` · ${next[i].steps} steps` : "");
    show(points);
    startDrag(e, {
      slop: 1,
      move: (_dx, dy) => {
        if (points[i].shape === "hold") return;
        const next = points.slice();
        next[i] = bent(points, i, -dy, h - 2 * PAD);
        send(next);
        show(next);
      },
      end: (moved) => {
        hideDragTip();
        if (moved) void store().commit();
      },
    });
  };
  const shapeTo = (i: number, shape: AutoShape) => setPoints(points.map((p, k) => (k === i ? { ...p, shape, tension: 0 } : p)));

  const dots = envEdit ? points.map((p, i) => ({ p, i, x: xOf(p.at) })).filter(({ p }) => p.at >= clip.offset && p.at <= clip.offset + clip.length) : [];
  const handles =
    envEdit && selected
      ? points.slice(0, -1).flatMap((p, i) => {
          const mid = (p.at + points[i + 1].at) / 2;
          const x = xOf(mid);
          if ((points[i + 1].at - p.at) / view.fpp < HANDLE_MIN_W || x < 0 || x > w) return [];
          return [{ i, x, y: yOf(curveAt(points, mid, slope)), shape: p.shape }];
        })
      : [];
  const openPanel = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    store().openClipPanel(clip.id, e.clientX, e.clientY);
  };

  return (
    <div
      ref={body}
      className={`clip auto${selected ? " sel" : ""}`}
      style={{ left, width: w, ["--c" as string]: color, background: shade(color || token("--text-faint"), 0.24) }}
      data-clip={clip.id}
      onPointerDown={onBody}
      onPointerMove={onHover}
      onDoubleClick={onDouble}
      onContextMenu={openPanel}
      data-hint={
        envEdit
          ? "Click the line to add a point and drag it · double-click anywhere adds one there · drag the body to move the clip (Alt skips the snap) · right-click for the clip's settings"
          : "Drag to move the clip (Alt skips the snap) · press E to edit its points · right-click for the clip's settings"
      }
    >
      <div className="ct" data-hint={`${clip.name} · drag to move · right-click for the clip's settings`}>
        <span className="nm" style={{ paddingLeft: Math.max(0, -left) }}>
          {clip.name}
        </span>
      </div>
      <div className="clipcv" style={{ width: w, height: h }}>
        <canvas ref={canvas} />
      </div>
      {handles.map(({ i, x, y, shape }) => (
        <div
          key={`h${i}`}
          className="th2"
          style={{ left: x, top: TITLE_H + y }}
          onPointerDown={onHandle(i)}
          onDoubleClick={(e) => {
            e.stopPropagation();
            if (shape !== "curve" || points[i].tension) shapeTo(i, "curve");
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            setMenu({ at: { x: e.clientX, y: e.clientY }, segment: i });
          }}
          data-hint={`${shape === "stairs" ? "Drag up for more steps, down for fewer" : shape === "hold" ? "Hold: it jumps at the next point" : "Drag up or down to bend"} · right-click for the shape · double-click makes it straight`}
        />
      ))}
      {x0 >= -EDGE && <div className="edge l" onPointerDown={onEdge("l")} data-hint="Drag to trim the start · snaps to the grid, hold Alt for free" />}
      {x1 <= width + EDGE && <div className="edge r" onPointerDown={onEdge("r")} data-hint="Drag to trim the end · snaps to the grid, hold Alt for free" />}
      {dots.map(({ p, i, x }) => (
        <div
          key={i}
          className={`ep${picked === i ? " on" : ""}`}
          style={{ left: clamp(x, 3, Math.max(3, w - 3)), top: TITLE_H + yOf(p.value) }}
          onPointerDown={(e) => {
            if (e.ctrlKey || e.metaKey || e.shiftKey) return;
            dragPoint(e, points, i, false);
          }}
          onDoubleClick={(e) => {
            e.stopPropagation();
            if (!justAdded(clip.id) && p.value !== rest) setPoints(points.map((q, k) => (k === i ? { ...q, value: rest } : q)));
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            deletePoint(i);
          }}
          data-hint={`${valueText(p.value)} · drag to move (snaps to the grid and the default, Alt skips both) · right-click or Del deletes · double-click for the default, ${valueText(rest)}`}
        />
      ))}
      {menu && (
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
      )}
    </div>
  );
}

function LaneMenu({ at, lane, onRename, onClose }: { at: MenuAt; lane: AutoLaneState; onRename: () => void; onClose: () => void }) {
  return (
    <PopMenu at={at} title={lane.name} onClose={onClose}>
      <MenuItem label="Rename…" keys="Dbl-click" run={onRename} close={onClose} />
      <MenuItem
        label="Delete lane"
        close={onClose}
        run={() =>
          void store()
            .apply({ type: "delete_automation_lane", lane: lane.id })
            .then((ok) => ok && store().showToast(`Deleted ${lane.name}`, { action: { label: "Undo", run: () => void store().undo() } }))
        }
      />
    </PopMenu>
  );
}

/** A lane of automation: its name and power, and its clips. */
export function AutoLane({
  lane,
  onResize,
  onMove,
}: {
  lane: AutoLaneState;
  onResize: (e: React.PointerEvent) => void;
  /** A press on the header outside its controls, which drags the lane. */
  onMove: (e: React.PointerEvent) => void;
}) {
  const view = useSession((s) => s.view);
  const width = useSession((s) => s.width);
  const range = useSession((s) => s.range);
  const selected = useSession((s) => s.selected);
  const ref = useRef<HTMLDivElement>(null);
  const height = useLaneSize(ref);
  const [menu, setMenu] = useState<MenuAt | null>(null);
  const [renaming, setRenaming] = useState(false);

  const toFrame = (clientX: number) => Math.max(0, view.start + (clientX - ref.current!.getBoundingClientRect().left) * view.fpp);
  const px = (f: number) => (f - view.start) / view.fpp;

  const onDouble = (e: React.MouseEvent) => {
    const at = Math.round(e.altKey ? toFrame(e.clientX) : snapTo(toFrame(e.clientX), snapStep()));
    openControlMenu({
      kind: "pick",
      title: "Automate",
      channel: lane.under,
      at: { x: e.clientX, y: e.clientY },
      pick: (target) => void automateAt(target, lane.id, at),
    });
  };

  return (
    <>
      <div
        className={`th auto${lane.on ? "" : " off"}`}
        onPointerDown={(e) => {
          if (!renaming && e.button === 0 && !(e.target as HTMLElement).closest(".rsz, button, input")) onMove(e);
        }}
        onContextMenu={(e) => {
          e.preventDefault();
          setMenu({ x: e.clientX, y: e.clientY });
        }}
      >
        <div className="rsz" onPointerDown={onResize} data-hint="Drag to resize this lane · Alt+drag resizes all · double-click resets" />
        <PowerButton
          on={lane.on}
          aria-label={`${lane.name} power`}
          onClick={() => void store().apply({ type: "set_automation_lane", lane: lane.id, on: !lane.on })}
          data-hint={lane.on ? "On · click so its clips do nothing" : "Off: its clips do nothing · click to turn on"}
        />
        {renaming ? (
          <input
            className="rn"
            autoFocus
            defaultValue={lane.name}
            onFocus={(e) => e.target.select()}
            onBlur={(e) => {
              setRenaming(false);
              const name = e.target.value.trim();
              if (name && name !== lane.name) void store().apply({ type: "set_automation_lane", lane: lane.id, name });
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") (e.target as HTMLInputElement).blur();
              if (e.key === "Escape") setRenaming(false);
            }}
          />
        ) : (
          <span
            className="an"
            onDoubleClick={() => setRenaming(true)}
            data-hint="Drag under another track, or to the bottom · double-click to rename · right-click to delete"
          >
            {lane.name}
          </span>
        )}
        {menu && <LaneMenu at={menu} lane={lane} onRename={() => setRenaming(true)} onClose={() => setMenu(null)} />}
      </div>
      <div
        className={`lane auto${lane.on ? "" : " off"}`}
        ref={ref}
        data-autolane={lane.id}
        onPointerDown={(e) => {
          const add = e.ctrlKey || e.metaKey;
          startMarquee(e, add, () => {
            if (!add) store().select(null);
          });
        }}
        onDoubleClick={onDouble}
        data-hint="Double-click to automate a control here · drag to select clips · audio goes on tracks"
      >
        <Grid view={view} width={width} />
        {lane.clips.map((c) => (
          <AutoClipView
            // Another control has another colour, default and readout.
            key={`${c.id} ${targetKey(c.target)}`}
            clip={c}
            lane={lane}
            height={height}
            view={view}
            width={width}
            selected={selected.includes(c.id)}
            toFrame={toFrame}
          />
        ))}
        {range && <div className="rangeov" style={{ left: px(range.a), width: Math.max(1, (range.b - range.a) / view.fpp) }} />}
        <Playhead className="playhead" lane />
      </div>
    </>
  );
}
