import { useLayoutEffect, useRef, useState } from "react";
import type { AutoClipState, AutoLaneState, AutoPoint } from "@/lib/api";
import { curveAt, jumpFrames, targetKey, trimmed, valueOf } from "@/lib/automation";
import { automateAt } from "@/lib/automate";
import { CANVAS_STEP, dragClips, EDGE, fitCanvas, shade, startMarquee, strokeCurve, TITLE_H } from "@/lib/clip-drag";
import { channelColor, controlInfo, defaultTravel, fmtControl, targetChannel } from "@/lib/controls";
import { startDrag } from "@/lib/drag";
import { snapTo } from "@/lib/grid";
import { useLaneSize } from "@/lib/lane-size";
import type { MenuAt } from "@/lib/popup";
import { useCurve } from "@/lib/use-curve";
import { openControlMenu } from "@/stores/control-menu";
import { snapStep, useSession, type View } from "@/stores/session-store";
import { PowerButton } from "@/ui/Button";
import { MenuItem, PopMenu } from "@/ui/Menu";
import { alpha, token } from "@/ui/tokens";
import { Grid } from "./Grid";
import { Playhead } from "./Playhead";

/** Room above the top of the travel and below its bottom, so the line and
 * its points stay whole at the ends. */
const PAD = 3;
const store = useSession.getState;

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
  strokeCurve(x, w, (px) => y(val(px)), corners, token("--env"));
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

  const setPoints = (next: AutoPoint[]) => store().apply({ type: "set_automation", clip: clip.id, points: next });
  const valueText = (v: number) => (info ? fmtControl(info, valueOf(info, v)) : "");
  const hint = envEdit
    ? "Click the line to add a point and drag it · double-click anywhere adds one there · drag the body to move the clip (Alt skips the snap) · right-click for the clip's settings"
    : "Drag to move the clip (Alt skips the snap) · press E to edit its points · right-click for the clip's settings";
  const curve = useCurve({
    clip: clip.id,
    start: clip.start,
    offset: clip.offset,
    stretch: 1,
    end: clip.offset + clip.length,
    points,
    top: 1,
    rest,
    slope,
    body,
    left,
    w,
    h,
    pad: PAD,
    view,
    toFrame,
    editing: envEdit,
    selected,
    picked,
    onPick: (index) => store().selectPoint(index < 0 ? null : { clip: clip.id, index }),
    text: valueText,
    hint,
    pointHint: (v) =>
      `${valueText(v)} · drag to move (snaps to the grid and the default, Alt skips both) · right-click or Del deletes · double-click for the default, ${valueText(rest)}`,
    draft: (next) => store().drag({ type: "set_automation", clip: clip.id, points: next }, { kind: "auto", autos: [{ lane: lane.id, clip: { ...clip, points: next } }] }),
    save: setPoints,
    remove: (i) => {
      if (points.length < 2) store().showToast("A curve keeps at least one point: delete the clip instead");
      else void setPoints(points.filter((_, k) => k !== i));
    },
  });

  if (w <= 0) return null;

  const onBody = (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    if (e.ctrlKey || e.metaKey || e.shiftKey) {
      // As on audio: a drag draws a marquee that adds, a click toggles.
      startMarquee(e, true, () => store().select(clip.id, true));
      return;
    }
    if (!(e.target as HTMLElement).closest(".ct") && curve.press(e)) return;
    store().selectPoint(null);
    dragClips(e, { id: clip.id, start: clip.start, len: clip.length, lane: lane.id });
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
      onPointerMove={curve.hover}
      onDoubleClick={(e) => {
        e.stopPropagation();
        curve.double(e);
      }}
      onContextMenu={openPanel}
      data-hint={hint}
    >
      <div className="ct" data-hint={`${clip.name} · drag to move · right-click for the clip's settings`}>
        <span className="nm" style={{ paddingLeft: Math.max(0, -left) }}>
          {clip.name}
        </span>
      </div>
      <div className="clipcv" style={{ width: w, height: h }}>
        <canvas ref={canvas} />
      </div>
      {curve.handles}
      {x0 >= -EDGE && <div className="edge l" onPointerDown={onEdge("l")} data-hint="Drag to trim the start · snaps to the grid, hold Alt for free" />}
      {x1 <= width + EDGE && <div className="edge r" onPointerDown={onEdge("r")} data-hint="Drag to trim the end · snaps to the grid, hold Alt for free" />}
      {curve.dots}
      {curve.menu}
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
