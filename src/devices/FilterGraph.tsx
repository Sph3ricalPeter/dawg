/** The Filter's curve, with one handle for its cutoff and resonance. */

import { useLayoutEffect, useRef, useState } from "react";
import type { DeviceState, FilterParams, Target } from "@/lib/api";
import { commitDrag, setDeviceParams } from "@/lib/chain-edit";
import { startDrag } from "@/lib/drag";
import { filterResponse, MAX_CUTOFF_HZ, MAX_RESONANCE, MIN_CUTOFF_HZ, MIN_RESONANCE } from "@/lib/filter";
import { clamp } from "@/lib/format";
import { holdIfAutomated } from "@/lib/live-controls";
import { paramsOf } from "@/lib/mixer";
import { useFollow } from "@/lib/use-automation";
import { openControlMenu } from "@/stores/control-menu";
import { useSession } from "@/stores/session-store";
import { alpha, token } from "@/ui/tokens";
import { drawGrid, fillCurve, type Geometry, geometry, sizeCanvas, strokeCurve, traceCurve } from "./graph";

/** The top of the graph, Hz: a little past the cutoff's end, so the handle
 * stays inside. */
const TOP_HZ = 24_000;
/** The graph's scale, ±dB: the highest resonance peaks at 22. */
const RANGE = 24;

/** The types and slopes in the engine's order, as automation counts them. */
const TYPES: FilterParams["type"][] = ["low_pass", "high_pass", "band_pass", "notch"];
const SLOPES: FilterParams["slope"][] = [12, 24];

/** A resonance as the height of its peak in dB: how high the handle sits. */
const peakDb = (q: number) => 20 * Math.log10(q);
const qOfPeak = (db: number) => Math.pow(10, db / 20);

/** What the curve is drawn on: made once per size, then drawn to as often
 * as every frame. */
interface Surface {
  x: CanvasRenderingContext2D;
  ax: Geometry;
  handle: HTMLElement;
}

/** Draws the filter as `p` has it, handle included. All of it follows from
 * the arguments and nothing goes through React, so the frame loop can call
 * it while the cutoff moves. */
function drawFilter(s: Surface, p: FilterParams, rate: number, color: string) {
  const { x, ax, handle } = s;
  x.clearRect(0, 0, ax.w, ax.h);
  const db = filterResponse(p, rate);
  // Past the top of what the project's rate can hold there is no sound.
  traceCurve(x, ax, (hz) => db(Math.min(hz, rate / 2)));
  strokeCurve(x, color);
  fillCurve(x, ax, alpha("--white", 0.1));
  handle.style.left = `${ax.x(p.cutoffHz)}px`;
  handle.style.top = `${ax.y(peakDb(p.q))}px`;
}

export function FilterGraph({
  device,
  color,
  reset,
}: {
  device: DeviceState & { kind: "filter" };
  color: string;
  reset: Pick<FilterParams, "cutoffHz" | "q">;
}) {
  const rate = useSession((s) => s.session?.rate ?? 48_000);
  const graph = useRef<HTMLDivElement>(null);
  const back = useRef<HTMLCanvasElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const handle = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [surface, setSurface] = useState<Surface | null>(null);

  useLayoutEffect(() => {
    const el = graph.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useLayoutEffect(() => {
    const { w, h } = size;
    if (!back.current || !canvas.current || !handle.current || !w || !h) return;
    const ax = geometry(w, h, TOP_HZ, RANGE);
    const grid = sizeCanvas(back.current, w, h);
    if (grid) drawGrid(grid, ax, 12);
    const x = sizeCanvas(canvas.current, w, h);
    setSurface(x && { x, ax, handle: handle.current });
  }, [size]);

  // Drawn when something changes, and on every frame that automation moves
  // any of it: the handle, the curve and whether it's on.
  const draw = (p: FilterParams, on: boolean) => {
    if (!surface) return;
    drawFilter(surface, p, rate, on ? color : token("--text-faint"));
    surface.handle.classList.toggle("off", !on);
  };
  useLayoutEffect(() => draw(device, device.on), [surface, device, rate, color]); // eslint-disable-line react-hooks/exhaustive-deps
  const param = (name: string): Target => ({ type: "device_param", device: device.id, param: name });
  const own = [device.cutoffHz, device.q, TYPES.indexOf(device.type), SLOPES.indexOf(device.slope), device.on ? 1 : 0];
  const shown = ([cutoffHz, q, type, slope]: number[]): FilterParams => ({ cutoffHz, q, type: TYPES[type], slope: SLOPES[slope] });
  const live = useFollow(
    [param("cutoffHz"), param("q"), param("type"), param("slope"), { type: "device_on" as const, device: device.id }].map((target, i) => ({ target, own: own[i] })),
    (v) => draw(shown(v), !!v[4]),
    () => graph.current,
  );

  /** Sets the cutoff and resonance: one that is automated is held by hand,
   * the other is the device's own. */
  const set = (to: Partial<Pick<FilterParams, "cutoffHz" | "q">>, dragging: boolean) => {
    const mine = { ...paramsOf(device) };
    let changed = false;
    for (const key of ["cutoffHz", "q"] as const) {
      const v = to[key];
      if (v === undefined || holdIfAutomated(param(key), v)) continue;
      changed ||= mine[key] !== v;
      mine[key] = v;
    }
    if (changed || (dragging && useSession.getState().draft)) setDeviceParams(device, mine, dragging);
  };

  const onDown = (e: React.PointerEvent) => {
    if (!surface) return;
    const { ax } = surface;
    const p = paramsOf(device);
    // From where the handle is, which its automation may have moved.
    const at = live.read();
    const from = at.length ? shown(at) : p;
    const x0 = ax.x(from.cutoffHz);
    const y0 = ax.y(peakDb(from.q));
    // A straight drag leaves the other one exactly as it was: not rounded,
    // and not held if it's automated.
    let across = false;
    let along = false;
    startDrag(e, {
      slop: 1,
      move: (dx, dy, ev) => {
        across ||= dx !== 0;
        along ||= dy !== 0;
        // Shift moves a tenth as far.
        const k = ev.shiftKey ? 0.1 : 1;
        const hz = clamp(ax.hz(x0 + dx * k), MIN_CUTOFF_HZ, MAX_CUTOFF_HZ);
        const q = clamp(qOfPeak(ax.dbAt(y0 + dy * k)), MIN_RESONANCE, MAX_RESONANCE);
        set(
          {
            ...(across && { cutoffHz: Math.round(hz * 10) / 10 }),
            ...(along && { q: dy ? Math.round(q * 1000) / 1000 : from.q }),
          },
          true,
        );
      },
      end: (moved) => {
        if (moved && useSession.getState().draft) commitDrag();
      },
    });
  };

  return (
    <div className="eqg" ref={graph}>
      <canvas ref={back} />
      <canvas ref={canvas} />
      <div
        ref={handle}
        className={`eqn${device.on ? "" : " off"}`}
        onPointerDown={onDown}
        onDoubleClick={() => set(reset, false)}
        onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          openControlMenu({ kind: "control", target: param("cutoffHz"), at: { x: e.clientX, y: e.clientY } });
        }}
        data-hint="Drag sideways for the cutoff, up or down for the resonance (Shift fine) · double-click resets both · right-click to automate the cutoff"
      />
    </div>
  );
}
