/**
 * Automation as the engine works it out (`dawg_core::automation`): the
 * curve (clip volume envelopes' too), what a control's value is at a frame,
 * and how a control's travel maps to its real units. Pure functions of plain data, so the frame loop
 * and canvases call them freely and `tests/automation.test.ts` checks them
 * against the engine's own values. Keep it free of `@/` imports: the test
 * runs in bare Node.
 */

import type { AutoClipState, AutoLaneState, AutoPoint, AutoShape, ControlInfo, EnvPoint, Target } from "./api";

/** A point of either kind of curve: `value` is travel on an automation clip
 * and linear gain on a clip's volume envelope, whose holds and stairs can
 * also be `mirrored`. */
export type CurvePoint = AutoPoint & Pick<EnvPoint, "mirrored">;

/** As `automation::{JUMP_SECONDS, TENSION, MIN_STEPS, MAX_STEPS}`. */
const JUMP_SECONDS = 0.02;
const TENSION = 12;
export const MIN_STEPS = 2;
export const MAX_STEPS = 32;
/** Shortest clip, frames (`command::MIN_CLIP`). */
const MIN_CLIP = 16;
/** Where 0 dB sits on a level's travel (`device::UNITY_TRAVEL`). */
export const UNITY_TRAVEL = 0.75;

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Frames a hold's or a stair's jump takes. */
export function jumpFrames(rate: number): number {
  return Math.round(JUMP_SECONDS * rate);
}

/** `automation::bend`: how far a segment has come at `t` of its length. */
export function bend(t: number, c: number): number {
  const a = TENSION * c;
  return Math.abs(a) < 1e-6 ? t : Math.expm1(a * t) / Math.expm1(a);
}

/** The tension that puts the middle of a bent segment at `y` (0 to 1). */
export function tensionAt(y: number): number {
  return clamp((Math.log(1 / clamp(y, 1e-6, 1 - 1e-6) - 1) * 2) / TENSION, -1, 1);
}

function jump(into: number, whole: number, slope: number): number {
  return slope <= 0 ? 0 : clamp((into - (whole - slope)) / slope, 0, 1);
}

/** Points at or before `x`. */
function reached(points: CurvePoint[], x: number): number {
  let lo = 0;
  let hi = points.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (points[mid].at <= x) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

/** `automation::curve_at`: the curve at `x` frames from its start. `slope`
 * is `jumpFrames` at the project's rate (`envSlope` for an envelope). */
export function curveAt(points: CurvePoint[], x: number, slope: number): number {
  const k = reached(points, x);
  if (k === points.length) return points.length ? points[k - 1].value : NaN;
  const b = points[k];
  if (k === 0) return b.value;
  const a = points[k - 1];
  const len = b.at - a.at;
  const into = x - a.at;
  const y = a.mirrored ? 1 - rise(a, len - into, len, slope) : rise(a, into, len, slope);
  return a.value + (b.value - a.value) * y;
}

/** `automation::rise`: how far the segment after `a`, `len` frames long, has
 * come (0 to 1) `into` frames in. */
function rise(a: CurvePoint, into: number, len: number, slope: number): number {
  const t = into / len;
  switch (a.shape) {
    case "curve":
      return bend(t, a.tension);
    case "s": {
      const s = sBend(a.tension);
      return t < 0.5 ? 0.5 * bend(2 * t, s) : 1 - 0.5 * bend(2 - 2 * t, s);
    }
    case "hold":
      return jump(into, len, Math.min(slope, len));
    case "stairs": {
      const n = clamp(a.steps, MIN_STEPS, MAX_STEPS);
      const tread = len / n;
      const at = Math.min(Math.floor(into / tread), n - 1);
      return (at + jump(into - at * tread, tread, Math.min(slope, tread / 2))) / n;
    }
  }
}

/** The tension of an S's first half, as a curve; its second has the
 * opposite. */
const sBend = (tension: number) => (3 * 4 ** tension) / TENSION;

/* ---- Clip volume envelopes ---- */

/** The slope of an envelope's jumps, in source frames: as long as
 * automation's once the clip plays at `stretch`. */
export function envSlope(stretch: number, rate: number): number {
  return jumpFrames(rate) / stretch;
}

const curves = new WeakMap<EnvPoint[], CurvePoint[]>();

/** An envelope's points as the curve tools take them. */
export function envCurve(env: EnvPoint[]): CurvePoint[] {
  let c = curves.get(env);
  if (!c) {
    c = env.map((p) => ({ at: p.at, value: p.gain, tension: p.tension ?? 0, shape: p.shape ?? "curve", steps: p.steps ?? 4, mirrored: p.mirrored }));
    curves.set(env, c);
  }
  return c;
}

/** And back, without what a straight line leaves out. */
export function curveEnv(points: CurvePoint[]): EnvPoint[] {
  return points.map((p) => ({
    at: p.at,
    gain: p.value,
    ...(p.tension ? { tension: p.tension } : {}),
    ...(p.shape !== "curve" ? { shape: p.shape } : {}),
    ...(p.steps !== 4 ? { steps: p.steps } : {}),
    ...(p.mirrored ? { mirrored: true } : {}),
  }));
}

/** `Clip::envelope_at`: the gain at source frame `at`. */
export function envelopeAt(env: EnvPoint[], at: number, slope: number): number {
  return env.length ? curveAt(envCurve(env), at, slope) : 1;
}

/** `env` slid by `delta` source frames, kept inside a source of `frames`
 * frames. A point pushed past either end is cut there, so the line stays
 * the same up to the edge. */
export function shiftEnvelope(env: EnvPoint[], delta: number, frames: number, slope: number): EnvPoint[] {
  if (!env.length || !delta) return env;
  let moved = envCurve(env).map((p) => ({ ...p, at: p.at + delta }));
  const end = Math.max(0, frames - 1);
  if (moved[0].at < 0) moved = cutCurve(moved, 0, slope).points.filter((p) => p.at >= 0);
  if (moved[moved.length - 1].at > end) moved = cutCurve(moved, end, slope).points.filter((p) => p.at <= end);
  return curveEnv(moved);
}

/* ---- What a control's value is ---- */

/** Names a control, for maps and comparisons. */
export function targetKey(t: Target): string {
  switch (t.type) {
    case "device_param":
      return `d${t.device}.${t.param}`;
    case "device_on":
      return `d${t.device}`;
    case "volume":
      return `v${t.channel}`;
    case "pan":
      return `p${t.channel}`;
    case "send":
      return `s${t.from}>${t.to}`;
  }
}

/** Each automated control's clips, the one that decides first: the latest
 * start, then the higher lane, then the lower id. */
export type Curves = Map<string, AutoClipState[]>;

/** The clips of the lanes that are on, by the control they drive. `lanes`
 * run from the top of the timeline down. */
export function curvesOf(lanes: AutoLaneState[]): Curves {
  const out = new Map<string, { row: number; clip: AutoClipState }[]>();
  lanes.forEach((lane, row) => {
    if (!lane.on) return;
    for (const clip of lane.clips) {
      if (clip.length <= 0) continue;
      const key = targetKey(clip.target);
      const list = out.get(key);
      if (list) list.push({ row, clip });
      else out.set(key, [{ row, clip }]);
    }
  });
  return new Map(
    [...out].map(([key, list]) => [
      key,
      list.sort((a, b) => b.clip.start - a.clip.start || a.row - b.row || a.clip.id - b.clip.id).map((x) => x.clip),
    ]),
  );
}

/** A clip's travel at timeline frame `t`. */
export function clipAt(c: AutoClipState, t: number, slope: number): number {
  return curveAt(c.points, c.offset + (t - c.start), slope);
}

/** Where one control's clips (from `curvesOf`) put it at timeline frame
 * `t`: the first that covers it, else the end value of the one that ended
 * last. Null before its first clip, where it has its own value. */
export function travelAt(clips: AutoClipState[], t: number, slope: number): number | null {
  let last: AutoClipState | null = null;
  for (const c of clips) {
    const end = c.start + c.length;
    if (c.start <= t && t < end) return clipAt(c, t, slope);
    if (end <= t && (!last || end > last.start + last.length)) last = c;
  }
  return last && clipAt(last, last.start + last.length, slope);
}

/* ---- Travel and real units ---- */

/** `FieldInfo::value`: the control's value at `t` of its travel; for a
 * level in dB, for a choice its place in `choices`. */
export function valueOf(info: ControlInfo, t: number): number {
  const { min, max } = info;
  if (t <= 0) return min;
  if (t >= 1) return max;
  switch (info.scale) {
    case "linear":
      return min + (max - min) * t;
    case "log":
      return min * (max / min) ** t;
    case "stepped":
      if (info.unit === "flag") return t > 0.5 ? 1 : 0;
      return Math.min(min + Math.floor(t * (max - min + 1)), max);
    case "volume":
      return t <= UNITY_TRAVEL ? Math.max(min, 40 * Math.log10(t / UNITY_TRAVEL)) : (max * (t - UNITY_TRAVEL)) / (1 - UNITY_TRAVEL);
  }
}

/** `FieldInfo::travel`: how far along its travel the control is at `v`. */
export function travelOf(info: ControlInfo, v: number): number {
  const { min, max } = info;
  const x = clamp(v, min, max);
  let t: number;
  switch (info.scale) {
    case "linear":
      t = (x - min) / (max - min);
      break;
    case "log":
      t = Math.log(x / min) / Math.log(max / min);
      break;
    case "stepped":
      t = info.unit === "flag" ? (x !== 0 ? 1 : 0) : (Math.round(x - min) + 0.5) / (max - min + 1);
      break;
    case "volume":
      t = x <= min ? 0 : x <= 0 ? UNITY_TRAVEL * 10 ** (x / 40) : UNITY_TRAVEL + ((1 - UNITY_TRAVEL) * x) / max;
      break;
  }
  return clamp(t, 0, 1);
}

/* ---- Edits, as the engine will make them ---- */

/** A clip with its edges at `start` and `end`, as `automation::trim`: the
 * curve stays put in time, hidden points are kept, and it is flat before
 * its first point. `others` on its lane are in the way. */
export function trimmed(c: AutoClipState, start: number, end: number, others: AutoClipState[]): AutoClipState {
  let lo = 0;
  let hi = Infinity;
  for (const o of others) {
    if (o.id === c.id) continue;
    const e = o.start + o.length;
    if (e <= c.start) lo = Math.max(lo, e);
    if (o.start >= c.start + c.length) hi = Math.min(hi, o.start);
  }
  const s = clamp(start, lo, c.start + c.length - MIN_CLIP);
  const e = clamp(end, s + MIN_CLIP, hi);
  const offset = s + c.offset - c.start;
  if (offset >= 0) return { ...c, start: s, length: e - s, offset };
  return { ...c, start: s, length: e - s, offset: 0, points: c.points.map((p) => ({ ...p, at: p.at - offset })) };
}

/** `points` with one more at `at`, on the curve, and its place in them. A
 * cut `curve` or `hold` keeps its line; an S or stairs carry on in both
 * halves. */
export function withPoint(points: CurvePoint[], at: number, slope: number): { points: CurvePoint[]; index: number } {
  const same = points.findIndex((p) => p.at === at);
  if (same >= 0) return { points, index: same };
  const k = reached(points, at);
  const next = points.slice();
  const p: CurvePoint = { at, value: curveAt(points, at, slope), tension: 0, shape: "curve", steps: 4 };
  if (k > 0 && k < points.length) {
    const a = points[k - 1];
    const t = (at - a.at) / (points[k].at - a.at);
    p.shape = a.shape;
    p.mirrored = a.mirrored;
    p.steps = a.steps;
    p.tension = a.tension;
    if (a.shape === "curve") {
      // Part of an exponential is one too, as bent as it is long.
      next[k - 1] = { ...a, tension: a.tension * t };
      p.tension = a.tension * (1 - t);
    } else if (a.shape === "stairs") {
      const left = clamp(Math.round(a.steps * t), MIN_STEPS, MAX_STEPS);
      next[k - 1] = { ...a, steps: left };
      p.steps = clamp(a.steps - left, MIN_STEPS, MAX_STEPS);
    }
  }
  next.splice(k, 0, p);
  return { points: next, index: k };
}

/** `withPoint` that keeps the line as it is whatever the shape, by the
 * points it takes: an S becomes its two halves, and the stair or the jump
 * the cut lands in comes away on its own. */
export function cutCurve(points: CurvePoint[], at: number, slope: number): { points: CurvePoint[]; index: number } {
  const k = reached(points, at);
  if (k === 0 || k === points.length || points[k - 1].at === at) return withPoint(points, at, slope);
  const a = points[k - 1];
  const b = points[k];
  const len = b.at - a.at;
  /** The curve's own value `into` frames after `a`, starting `seg`. */
  const on = (into: number, value: number, seg: Partial<CurvePoint>): CurvePoint => ({ ...a, mirrored: undefined, ...seg, at: a.at + into, value });
  let parts: CurvePoint[] = [a];
  if (a.shape === "s" && len > 1) {
    const s = sBend(a.tension);
    parts = [on(0, a.value, { shape: "curve", tension: s }), on(Math.round(len / 2), (a.value + b.value) / 2, { shape: "curve", tension: -s })];
  } else if (a.shape === "stairs" && len / a.steps > 1) {
    const n = a.steps;
    const i = clamp(Math.floor(((at - a.at) / len) * n), 0, n - 1);
    parts = [
      [0, i],
      [i, i + 1],
      [i + 1, n],
    ].flatMap(([from, to]) => {
      const steps = to - from;
      if (!steps) return [];
      const seg: Partial<CurvePoint> = steps === 1 ? { shape: "hold", steps: 4 } : { shape: "stairs", steps };
      return [on(Math.round((from * len) / n), a.value + ((b.value - a.value) * from) / n, { ...seg, mirrored: a.mirrored })];
    });
  }
  let next = [...points.slice(0, k - 1), ...parts, ...points.slice(k)];
  const j = reached(next, at);
  const h = next[j - 1];
  const e = next[j];
  if (h.shape === "hold" && h.at !== at) {
    // Inside a jump's slope, the slope is a line of its own.
    const steep = Math.round(Math.min(slope, a.shape === "stairs" ? (e.at - h.at) / 2 : e.at - h.at));
    const from = h.mirrored ? h.at : e.at - steep;
    if (at > from && at < from + steep) {
      const line = { tension: 0, shape: "curve", mirrored: undefined } as const;
      next = [
        ...next.slice(0, j - 1),
        ...(!h.mirrored && from > h.at ? [h] : []),
        { ...h, ...line, at: from },
        ...(h.mirrored && from + steep < e.at ? [{ ...h, at: from + steep, value: e.value }] : []),
        ...next.slice(j),
      ];
    }
  }
  return withPoint(next, at, slope);
}

/** How far each side of a stretch's edge its two corner points sit. */
const CORNER_SECONDS = 0.003;

/** `points` ready for the stretch from `a` to `b` to be moved as a block:
 * with corners just inside each edge and, where the curve goes on past it,
 * just outside, so that only a short slope there gives. A point already at
 * an edge is the corner outside. `lo` and `hi` are the ends of what shows
 * of the curve, and `rate` its frames a second. The points `from` to `to`
 * are the ones to move; null when the stretch is too short. */
export function stretchOf(
  points: CurvePoint[],
  a: number,
  b: number,
  { lo, hi, rate, slope }: { lo: number; hi: number; rate: number; slope: number },
): { points: CurvePoint[]; from: number; to: number } | null {
  const left = Math.round(Math.max(a, lo));
  const right = Math.round(Math.min(b, hi));
  if (right - left < 4) return null;
  const gap = clamp(Math.round(CORNER_SECONDS * rate), 1, Math.floor((right - left) / 4));
  const inner = [left > lo ? left + gap : lo, right < hi ? right - gap : hi];
  let next = points;
  const add = (at: number) => {
    next = cutCurve(next, at, slope).points;
  };
  add(inner[0]);
  add(inner[1]);
  if (left > lo && !next.some((p) => p.at >= left - gap && p.at < inner[0])) add(Math.max(lo, left - gap));
  if (right < hi && !next.some((p) => p.at > inner[1] && p.at <= right + gap)) add(Math.min(hi, right + gap));
  const from = next.findIndex((p) => p.at >= inner[0]);
  const to = next.findLastIndex((p) => p.at <= inner[1]);
  const straight = (p: CurvePoint): CurvePoint => ({ ...p, tension: 0, shape: "curve", mirrored: undefined });
  next = next.map((p, i) => ((i === from - 1 && left > lo) || (i === to && right < hi) ? straight(p) : p));
  return { points: next, from, to };
}

/** The points of a stretch moved by `d`, each no further than 0 and `top`. */
export function moveStretch(s: { points: CurvePoint[]; from: number; to: number }, d: number, top: number): CurvePoint[] {
  return s.points.map((p, i) => (i >= s.from && i <= s.to ? { ...p, value: clamp(p.value + d, 0, top) } : p));
}

/** The segment after point `i`, bent by its handle: `dy` px up from where
 * the drag found it, on a curve where a value of 1 is `h` px high. The handle of a
 * `curve` stays under the mouse; an S gets harder and stairs get more
 * steps going up. */
export function bent(points: CurvePoint[], i: number, dy: number, h: number): CurvePoint {
  const a = points[i];
  const b = points[i + 1];
  switch (a.shape) {
    case "curve": {
      const rise = (b.value - a.value) * h;
      // A nearly flat segment would take a tiny move for a full bend.
      const span = (rise < 0 ? -1 : 1) * Math.max(Math.abs(rise), 40);
      const tension = tensionAt(bend(0.5, a.tension) + dy / span);
      return { ...a, tension: Math.abs(tension) < 0.02 ? 0 : tension };
    }
    case "s":
      return { ...a, tension: clamp(a.tension + dy / 80, -1, 1) };
    case "stairs":
      return { ...a, steps: clamp(a.steps + Math.round(dy / 6), MIN_STEPS, MAX_STEPS) };
    case "hold":
      return a;
  }
}

export const SHAPES: { shape: AutoShape; name: string; hint: string }[] = [
  { shape: "curve", name: "Curve", hint: "One bend: drag the handle up or down" },
  { shape: "s", name: "S-curve", hint: "Eases out of one point and into the next" },
  { shape: "hold", name: "Hold", hint: "Stays at the left point's value, then jumps" },
  { shape: "stairs", name: "Stairs", hint: "Equal steps between the two values: drag the handle up for more" },
];
