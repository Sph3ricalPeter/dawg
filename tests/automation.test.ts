/** Checks the UI's copy of the automation maths against the engine's own
 * values. Run by `npm test`, in bare Node. */

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import type { AutoClipState, AutoLaneState, AutoPoint, ControlInfo, ControlTable, Target } from "../src/lib/api.ts";
import { bend, bent, curveAt, curvesOf, targetKey, tensionAt, travelAt, travelOf, trimmed, valueOf, withPoint } from "../src/lib/automation.ts";

const fixture = <T>(name: string): T =>
  JSON.parse(readFileSync(new URL(`../crates/dawg-core/tests/${name}`, import.meta.url), "utf8")) as T;
const near = (got: number, want: number, eps: number, what: string) =>
  assert.ok(Math.abs(got - want) <= eps, `${what}: ${got}, not ${want}`);

const vectors = fixture<{ slope: number; curves: { name: string; points: AutoPoint[]; samples: [number, number][] }[] }>(
  "automation_vectors.json",
);
const controls = fixture<{ table: ControlTable; samples: [number, number][][] }>("control_table.json");

test("the curve matches the engine's vectors", () => {
  assert.ok(vectors.curves.length >= 10);
  for (const c of vectors.curves) for (const [x, want] of c.samples) near(curveAt(c.points, x, vectors.slope), want, 1e-9, `${c.name} at ${x}`);
});

test("travel maps to the engine's values, and back", () => {
  const { devices, volume, pan, send, power } = controls.table;
  const all: ControlInfo[] = [...devices.flatMap((d) => d.controls), volume, pan, send, power];
  assert.equal(all.length, controls.samples.length);
  all.forEach((info, i) => {
    for (const [t, want] of controls.samples[i]) {
      const got = valueOf(info, t);
      near(got, want, Math.abs(want) * 1e-5 + 1e-5, `${info.name} at ${t}`);
      near(valueOf(info, travelOf(info, got)), got, Math.abs(got) * 1e-6 + 1e-6, `${info.name} back from ${got}`);
    }
  });
});

const pan: Target = { type: "pan", channel: 1 };
const point = (at: number, value: number, more: Partial<AutoPoint> = {}): AutoPoint => ({ at, value, tension: 0, shape: "curve", steps: 4, ...more });
const clip = (id: number, start: number, length: number, from: number, to: number): AutoClipState => ({
  id,
  start,
  length,
  offset: 0,
  target: pan,
  points: [point(0, from), point(length, to)],
  name: "",
});
const lane = (id: number, clips: AutoClipState[], on = true): AutoLaneState => ({ id, name: "Automation", on, under: null, clips });
const at = (lanes: AutoLaneState[], t: number) => {
  const c = curvesOf(lanes).get(targetKey(pan));
  return c ? travelAt(c, t, 960) : null;
};

test("the clip that starts last decides, then the one that ended last holds", () => {
  const lanes = [lane(1, [clip(10, 100, 100, 0, 1)]), lane(2, [clip(11, 150, 20, 0.4, 0.4)])];
  assert.equal(at(lanes, 99), null);
  assert.equal(at(lanes, 100), 0);
  assert.equal(at(lanes, 149), 0.49);
  assert.equal(at(lanes, 150), 0.4);
  assert.equal(at(lanes, 170), 0.7);
  assert.equal(at(lanes, 5000), 1);
  // A lane that is off doesn't count.
  assert.equal(at([lanes[0], { ...lanes[1], on: false }], 150), 0.5);
  assert.equal(at([lane(1, [clip(10, 100, 100, 0, 1)], false)], 150), null);
});

test("ties go to the higher lane, then the lower id", () => {
  const a = lane(1, [clip(12, 0, 100, 0.1, 0.1)]);
  const b = lane(2, [clip(11, 0, 100, 0.2, 0.2)]);
  assert.equal(at([a, b], 50), 0.1);
  assert.equal(at([b, a], 50), 0.2);
  // Both end together: the same one holds.
  assert.equal(at([b, a], 100), 0.2);
});

test("a trim keeps the curve where it is", () => {
  const c = clip(1, 1000, 1000, 0, 1);
  const inner = trimmed(c, 1250, 1500, []);
  assert.deepEqual([inner.start, inner.length, inner.offset], [1250, 250, 250]);
  const outer = trimmed(c, 400, 2500, []);
  assert.deepEqual([outer.start, outer.length, outer.offset], [400, 2100, 0]);
  assert.deepEqual(outer.points.map((p) => p.at), [600, 1600]);
  const walls = [clip(2, 500, 300, 0, 0), clip(3, 2100, 50, 0, 0)];
  const held = trimmed(c, 0, 9000, walls);
  assert.deepEqual([held.start, held.start + held.length], [800, 2100]);
});

test("a point added to a bent segment leaves the line as it was", () => {
  const points = [point(0, 0.2, { tension: 0.6 }), point(1000, 0.9), point(2000, 0.1, { shape: "hold" }), point(9000, 1)];
  for (const x of [250, 700, 1500, 4000]) {
    const { points: next, index } = withPoint(points, x, 960);
    assert.equal(next[index].at, x);
    for (let k = 0; k <= 9000; k += 90) near(curveAt(next, k, 960), curveAt(points, k, 960), 1e-9, `${x}: ${k}`);
  }
});

test("the tension handle follows the mouse", () => {
  for (const c of [-0.8, -0.2, 0, 0.3, 0.9]) near(tensionAt(bend(0.5, c)), c, 1e-9, `tension ${c}`);
  const points = [point(0, 0), point(100, 1)];
  const p = bent(points, 0, 20, 100);
  near(curveAt([p, points[1]], 50, 0), 0.7, 1e-9, "20 px up of 100");
  assert.equal(bent([point(0, 0, { shape: "stairs" }), points[1]], 0, 600, 100).steps, 32);
});
