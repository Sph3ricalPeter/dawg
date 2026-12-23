/** What audio and automation clips share on the timeline: their measures,
 * the canvas they draw on, snapping, the marquee and moving a selection. */

import type { AutoClipState, Command } from "./api";
import { startDrag } from "./drag";
import { clamp } from "./format";
import { snapTo } from "./grid";
import { allAutos, allClips, type AutoItem, foldedLanes, snapStep, useSession } from "@/stores/session-store";

/** Height of a clip's title strip. */
export const TITLE_H = 14;
/** Grab width of the trim zones at each clip edge. */
export const EDGE = 6;
/** A moved clip snaps to other clips' edges, 0 and the playhead within this
 * many pixels (Alt skips it). */
export const SNAP_PX = 8;

/** `hex` scaled towards black by `k` (0 to 1). */
export function shade(hex: string, k: number): string {
  const n = parseInt(hex.slice(1), 16);
  const c = (v: number) => Math.round(v * k);
  return `rgb(${c(n >> 16)},${c((n >> 8) & 255)},${c(n & 255)})`;
}

/** A clip's canvas grows and shrinks in steps this wide, so a zoom doesn't
 * make the browser allocate it again on every frame. */
export const CANVAS_STEP = 256;

/** `canvas` at `w` by `h` CSS px, cleared, drawing in CSS px; only
 * reallocated when its size changes. */
export function fitCanvas(canvas: HTMLCanvasElement, w: number, h: number) {
  const dpr = window.devicePixelRatio || 1;
  const cw = Math.max(1, Math.round(w * dpr));
  const ch = Math.max(1, Math.round(h * dpr));
  if (canvas.width !== cw) canvas.width = cw;
  if (canvas.height !== ch) canvas.height = ch;
  if (canvas.style.width !== `${w}px`) canvas.style.width = `${w}px`;
  if (canvas.style.height !== `${h}px`) canvas.style.height = `${h}px`;
  const x = canvas.getContext("2d");
  x?.setTransform(1, 0, 0, 1, 0, 0);
  x?.clearRect(0, 0, cw, ch);
  x?.setTransform(dpr, 0, 0, dpr, 0, 0);
  return x;
}

/** Traces a clip's curve from 0 to `w` px and strokes it, leaving its path
 * to be filled. `y` is the line's height at a px; `corners` are its points'. */
export function strokeCurve(x: CanvasRenderingContext2D, w: number, y: (px: number) => number, corners: number[], color: string) {
  x.beginPath();
  let k = 0;
  x.moveTo(0, y(0));
  for (let i = 1; i <= w; i++) {
    // Points between two columns are corners of the line too.
    for (; k < corners.length && corners[k] < i; k++) if (corners[k] > 0) x.lineTo(corners[k], y(corners[k]));
    x.lineTo(i, y(i));
  }
  x.strokeStyle = color;
  x.lineWidth = 1.5;
  x.lineJoin = "round";
  x.stroke();
}

/** Timeline frames worth snapping to: 0, the playhead and the edges of every
 * clip on show that isn't being moved. */
export function snapPoints(exclude: number[]): number[] {
  const s = useSession.getState();
  const out = [0, s.playhead];
  if (s.session) {
    for (const { clip } of allClips(s.session)) {
      if (!exclude.includes(clip.id)) out.push(clip.start, clip.start + clip.len);
    }
    const hidden = foldedLanes(s.session, s.folded);
    for (const { lane, clip } of allAutos(s.session)) {
      if (!hidden.includes(lane) && !exclude.includes(clip.id)) out.push(clip.start, clip.start + clip.length);
    }
  }
  return out;
}

/** A selection rectangle from a press until release, as in the mockup: it
 * selects every clip it touches. With `add`, on top of the selection there
 * was. A plain click runs `onClick`. */
export function startMarquee(e: React.PointerEvent, add: boolean, onClick: () => void) {
  const store = useSession.getState();
  const base = add ? store.selected : [];
  const x0 = e.clientX;
  const y0 = e.clientY;
  let box: HTMLDivElement | null = null;
  startDrag(e, {
    move: (_dx, _dy, ev) => {
      if (!box) {
        box = document.createElement("div");
        box.className = "marquee";
        document.body.appendChild(box);
      }
      const l = Math.min(x0, ev.clientX);
      const t = Math.min(y0, ev.clientY);
      const r = Math.max(x0, ev.clientX);
      const b = Math.max(y0, ev.clientY);
      Object.assign(box.style, { left: `${l}px`, top: `${t}px`, width: `${r - l}px`, height: `${b - t}px` });
      const hit: number[] = [];
      document.querySelectorAll<HTMLElement>(".clip[data-clip]").forEach((el) => {
        const c = el.getBoundingClientRect();
        if (c.left < r && c.right > l && c.top < b && c.bottom > t) hit.push(Number(el.dataset.clip));
      });
      useSession.getState().setSelected([...new Set([...base, ...hit])]);
    },
    end: (moved) => {
      box?.remove();
      if (!moved) onClick();
    },
  });
}

/** The track a pointer is over, by the lane under it. */
function trackAt(x: number, y: number): number | null {
  const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-track]");
  return el ? Number(el.dataset.track) : null;
}

/** The automation lane a pointer is over. */
function autoLaneAt(x: number, y: number): number | null {
  const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-autolane]");
  return el ? Number(el.dataset.autolane) : null;
}

/** How far to move something `len` long at `start` so that an edge lands on
 * one of `snaps`, or its start on the grid, when `d` brings it near. */
function snapMove(start: number, len: number, d: number, snaps: number[]): number {
  const tol = SNAP_PX * useSession.getState().view.fpp;
  let best = tol;
  let snapped = d;
  const s0 = start + d;
  for (const p of snaps) {
    for (const [dist, nd] of [
      [Math.abs(p - s0), p - start],
      [Math.abs(p - (s0 + len)), p - len - start],
    ]) {
      if (dist < best) {
        best = dist;
        snapped = nd;
      }
    }
  }
  // Away from those, the start lands on the grid.
  const step = snapStep();
  return best === tol && step ? snapTo(s0, step) - start : snapped;
}

/** An automation clip that moves: its lane, and that lane's place among the
 * ones on show, -1 when it's folded away. */
interface MovedAuto {
  clip: AutoClipState;
  lane: number;
  row: number;
}

/** The moves of automation clips, in an order that never puts one where
 * another that is still to move sits: the engine makes room for a clip that
 * lands on another. Down or later in time, the last goes first. */
function moveAutos(items: MovedAuto[], to: (m: MovedAuto) => number, dt: number, d: number): Command[] {
  const down = dt > 0 ? -1 : 1;
  const later = d > 0 ? -1 : 1;
  return [...items]
    .sort((a, b) => (a.row - b.row) * down || (a.clip.start - b.clip.start) * later)
    .map((m) => ({ type: "move_automation" as const, clip: m.clip.id, start: m.clip.start + d, lane: to(m) }));
}

/** Drags a clip from a press on it: the selection moves together, `lead`'s
 * edges snapping. Up and down, only clips of the lead's own kind change
 * rows; automation clips stay on lanes and audio on tracks. Folded lanes
 * aren't rows: a selected clip on one moves in time only. A press that
 * doesn't move selects the clip alone. */
export function dragClips(e: React.PointerEvent, lead: { id: number; start: number; len: number; track?: number; lane?: number }) {
  const store = useSession.getState;
  if (e.button !== 0) return;
  if (!store().selected.includes(lead.id)) store().select(lead.id);
  const { session: s, selected: ids, view } = store();
  if (!s) return;
  const tracks = s.tracks.filter((t) => t.lane).map((t) => t.id);
  const hidden = foldedLanes(s, store().folded);
  const lanes = s.automationLanes.filter((l) => !hidden.includes(l)).map((l) => l.id);
  const audio = allClips(s)
    .filter((c) => ids.includes(c.clip.id))
    .map((c) => ({ clip: c.clip, row: tracks.indexOf(c.track.id) }));
  const autos: MovedAuto[] = allAutos(s)
    .filter((c) => ids.includes(c.clip.id))
    .map((c) => ({ clip: c.clip, lane: c.lane.id, row: lanes.indexOf(c.lane.id) }));
  const onLane = lead.lane !== undefined;
  const rows = onLane ? lanes : tracks;
  const mine = (onLane ? autos : audio).map((m) => m.row).filter((row) => row >= 0);
  const from = rows.indexOf((onLane ? lead.lane : lead.track)!);
  const minStart = Math.min(...[...audio, ...autos].map((m) => m.clip.start));
  const snaps = snapPoints(ids);
  let over = from;
  startDrag(e, {
    move: (dx, _dy, ev) => {
      let d = Math.round(dx * view.fpp);
      if (!ev.altKey) d = snapMove(lead.start, lead.len, d, snaps);
      d = Math.max(d, -minStart);
      const at = onLane ? autoLaneAt(ev.clientX, ev.clientY) : trackAt(ev.clientX, ev.clientY);
      if (at !== null && rows.includes(at)) over = rows.indexOf(at);
      const dt = clamp(over - from, -Math.min(...mine), rows.length - 1 - Math.max(...mine));
      const items = audio.map(({ clip, row }) => ({ track: tracks[row + (onLane ? 0 : dt)], clip: { ...clip, start: clip.start + d } }));
      const laneOf = (m: MovedAuto) => (onLane && m.row >= 0 ? lanes[m.row + dt] : m.lane);
      const moved: AutoItem[] = autos.map((m) => ({ lane: laneOf(m), clip: { ...m.clip, start: m.clip.start + d } }));
      store().drag(
        {
          type: "batch",
          commands: [
            ...items.map((it) => ({ type: "move_clip" as const, clip: it.clip.id, track: it.track, start: it.clip.start })),
            ...moveAutos(autos, laneOf, onLane ? dt : 0, d),
          ],
        },
        items.length ? { kind: "clips", items, autos: moved } : { kind: "auto", autos: moved },
      );
    },
    end: (moved) => {
      if (moved) void store().commit();
      else store().select(lead.id);
    },
  });
}
