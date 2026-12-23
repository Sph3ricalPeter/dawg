/** What the response graphs (the EQ's and the filter's) are drawn with:
 * scales, the grid and the curve. Plain functions of a canvas and numbers,
 * outside React, so a frame loop can call them. */

import { fmtHzShort, MIN_FREQ } from "@/lib/eq";
import { clamp } from "@/lib/format";
import { token } from "@/ui/tokens";

const GRID_HZ = [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000];

/** The graph's scales: frequency ↔ x across `w` px, log from 10 Hz to
 * `top`; dB ↔ y over `h` px, ±`range` dB. */
export function geometry(w: number, h: number, top: number, range: number) {
  const l0 = Math.log(MIN_FREQ);
  const l1 = Math.log(top);
  return {
    w,
    h,
    top,
    range,
    x: (hz: number) => ((Math.log(hz) - l0) / (l1 - l0)) * w,
    hz: (x: number) => Math.exp(l0 + (x / w) * (l1 - l0)),
    y: (db: number) => h / 2 - (db / range) * (h / 2 - 8),
    dbAt: (py: number) => ((h / 2 - py) / (h / 2 - 8)) * range,
  };
}
export type Geometry = ReturnType<typeof geometry>;

/** Sizes a canvas to `w` by `h` CSS px, sharp at the display's scale, and
 * returns its context, drawing in CSS px. This reallocates the canvas: call
 * it when the size changes, never per frame. */
export function sizeCanvas(c: HTMLCanvasElement, w: number, h: number): CanvasRenderingContext2D | null {
  const dpr = window.devicePixelRatio || 1;
  c.width = Math.round(w * dpr);
  c.height = Math.round(h * dpr);
  c.style.width = `${w}px`;
  c.style.height = `${h}px`;
  const x = c.getContext("2d");
  x?.setTransform(dpr, 0, 0, dpr, 0, 0);
  return x;
}

/** The frequency and dB lines with their labels, a dB line every `step`. */
export function drawGrid(x: CanvasRenderingContext2D, ax: Geometry, step: number) {
  const { w, h, top, range } = ax;
  x.font = `500 10px ${getComputedStyle(x.canvas).getPropertyValue("--mono") || "sans-serif"}`;
  x.textBaseline = "top";
  for (const hz of GRID_HZ) {
    if (hz > top) continue;
    const gx = Math.round(ax.x(hz)) + 0.5;
    x.fillStyle = token("--line");
    x.fillRect(gx, 0, 1, h);
    x.fillStyle = token("--fill-strong");
    x.fillText(fmtHzShort(hz), gx + 3, h - 12);
  }
  for (let db = -range; db <= range; db += step) {
    const gy = Math.round(ax.y(db)) + 0.5;
    x.fillStyle = db === 0 ? token("--line-dash") : token("--bg-3");
    x.fillRect(0, gy, w, 1);
    if (db !== -range && db !== range) {
      x.fillStyle = token("--fill-strong");
      x.fillText(`${db > 0 ? "+" : ""}${db}`, w - 22, gy + 2);
    }
  }
}

/** Starts a path along the response `db` (a point every 2 px). */
export function traceCurve(x: CanvasRenderingContext2D, ax: Geometry, db: (hz: number) => number) {
  // Off the graph, but not so far that the line turns into a wall.
  const max = ax.range * 1.5;
  x.beginPath();
  for (let px = 0; px <= ax.w; px += 2) {
    const py = ax.y(clamp(db(ax.hz(px)), -max, max));
    if (px === 0) x.moveTo(px, py);
    else x.lineTo(px, py);
  }
}

/** Fills between the path `traceCurve` left and the 0 dB line. */
export function fillCurve(x: CanvasRenderingContext2D, ax: Geometry, fill: string) {
  x.lineTo(ax.w, ax.y(0));
  x.lineTo(0, ax.y(0));
  x.closePath();
  x.fillStyle = fill;
  x.fill();
}

/** Strokes the path `traceCurve` left: the curve as heard. */
export function strokeCurve(x: CanvasRenderingContext2D, color: string) {
  x.strokeStyle = color;
  x.lineWidth = 2;
  x.stroke();
}
