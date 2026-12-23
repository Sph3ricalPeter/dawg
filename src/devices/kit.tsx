/**
 * What device cards are built from: knobs in real units, on/off buttons
 * and the gain reduction meter. A device's own file in this folder lists
 * its params as `ParamDef`s and lays them out with these.
 */

import { useEffect, useRef } from "react";
import type { DeviceParams, DeviceState } from "@/lib/api";
import { commitDrag, setDeviceParams } from "@/lib/chain-edit";
import { fmtHz } from "@/lib/eq";
import { clamp, fmtDb } from "@/lib/format";
import { onFrame } from "@/lib/frame-loop";
import { type KnobControl, knobControl } from "@/lib/knob";
import { useSession } from "@/stores/session-store";
import { type Concern, KnobField } from "@/ui/Knob";
import { RELEASE_DB } from "@/ui/meter-law";
import { KNOB, token } from "@/ui/tokens";

/** A device parameter: its range, unit and what its knob colour means. */
export interface ParamDef<K extends string> {
  key: K;
  label: string;
  min: number;
  max: number;
  /** Logarithmic travel (times, ratios). */
  log?: boolean;
  /** "dB" is a level (signed), "dB span" an amount of decibels, "travel"
   * how far up the knob is, as a percentage. */
  unit: "dB" | "dB span" | "ms" | "s" | "Hz" | ":1" | "%" | "x%" | "travel";
  concern: Concern;
  hint: string;
  /** A knob that steps through named values instead of a range. */
  choices?: { v: number; label: string }[];
}

/** The choice nearest `v`. */
const choiceAt = (d: ParamDef<string>, v: number) =>
  d.choices!.reduce((best, c, i) => (Math.abs(c.v - v) < Math.abs(d.choices![best].v - v) ? i : best), 0);

const norm = (d: ParamDef<string>, v: number) =>
  d.choices ? choiceAt(d, v) / (d.choices.length - 1) : d.log ? Math.log(v / d.min) / Math.log(d.max / d.min) : (v - d.min) / (d.max - d.min);
const denorm = (d: ParamDef<string>, n: number) =>
  d.choices ? d.choices[Math.round(clamp(n, 0, 1) * (d.choices.length - 1))].v : (d.log ? d.min * Math.pow(d.max / d.min, n) : d.min + n * (d.max - d.min));

/** A value as its knob reads it. */
function fmtParam(d: ParamDef<string>, v: number): string {
  if (d.choices) return d.choices[choiceAt(d, v)].label;
  switch (d.unit) {
    case "dB":
      return fmtDb(v);
    case "dB span":
      return `${v.toFixed(1)} dB`;
    case "ms":
      return v < 10 ? `${v.toFixed(1)} ms` : v < 1000 ? `${Math.round(v)} ms` : `${(v / 1000).toFixed(2)} s`;
    case "s":
      return v < 10 ? `${v.toFixed(2)} s` : `${v.toFixed(1)} s`;
    case "Hz":
      return fmtHz(v);
    case ":1":
      return `${v < 10 ? v.toFixed(1) : Math.round(v)}:1`;
    case "%":
      return `${Math.round(v * 100)}%`;
    case "x%":
      return `${Math.round(v * 100)}%`;
    case "travel":
      return `${Math.round(norm(d, v) * 100)}%`;
  }
}

/** Rounds a dragged value to what its readout can show. */
function tidy(d: ParamDef<string>, v: number): number {
  if (d.choices) return v;
  if (d.unit === "s") return Math.round(v * 100) / 100;
  if (d.unit === "Hz") return v < 1000 ? Math.round(v) : Math.round(v / 10) * 10;
  if (d.unit === "dB" || d.unit === "dB span") return Math.round(v * 10) / 10;
  if (d.unit === "%" || d.unit === "x%") return Math.round(v * 100) / 100;
  if (d.unit === "travel") return Math.round(v * 1000) / 1000;
  if (d.unit === "ms") return v < 10 ? Math.round(v * 100) / 100 : Math.round(v);
  return Math.round(v * 10) / 10;
}

/** Knob travel in 0..1, so log and linear params drag alike. */
const TRAVEL = { rate: 1 / 160, min: 0, max: 1, step: 0.05, res: 0.0005, detent: 0 };

export function ParamKnob<K extends string>({
  def,
  value,
  reset,
  onValue,
  size = KNOB.lg,
}: {
  def: ParamDef<K>;
  value: number;
  reset: number;
  onValue: (v: number, done: boolean) => void;
  size?: number;
}) {
  const ctl: KnobControl = knobControl(norm(def, value), TRAVEL, (n, done) => onValue(tidy(def, denorm(def, n)), done));
  return (
    <KnobField
      label={def.label}
      value={fmtParam(def, value)}
      f={norm(def, value)}
      size={size}
      concern={def.concern}
      control={ctl}
      onReset={() => onValue(reset, true)}
      hint={`${def.label} ${fmtParam(def, value)} · ${def.hint} · drag up or down (Shift fine) · double-click resets`}
    />
  );
}

/** Changes one field of a device's params. `done` ends a drag (its last
 * value becomes one undo step); a one-off change (a reset, a toggle) comes
 * as `done` with no drag before it and applies straight away. */
function paramSetter<P extends DeviceParams>(device: DeviceState, params: P) {
  return <K extends keyof P>(key: K, v: P[K], done: boolean) => {
    if (done && useSession.getState().draft) commitDrag();
    else setDeviceParams(device, { ...params, [key]: v }, !done);
  };
}

/** Most gain reduction the meter shows. */
const GR_RANGE = 24;

/** A gain reduction meter: falls from the top, drawn every
 * frame from the latest reading with the meters' ballistics. */
export function GrMeter({ device }: { device: number }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const text = useRef<HTMLSpanElement>(null);
  const playing = useSession((s) => s.playing);
  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    let shown = 0;
    let w = 0;
    let h = 0;
    let lastText = "";
    const draw = () => {
      const dpr = window.devicePixelRatio || 1;
      const cw = Math.round(c.clientWidth * dpr);
      const ch = Math.round(c.clientHeight * dpr);
      if (cw !== w || ch !== h) {
        w = c.width = cw;
        h = c.height = ch;
      }
      const x = c.getContext("2d");
      if (!x) return;
      x.fillStyle = token("--meter-bg");
      x.fillRect(0, 0, w, h);
      const f = clamp(shown / GR_RANGE, 0, 1);
      x.fillStyle = token("--gr");
      x.fillRect(0, 0, w, Math.round(f * h));
      const t = shown >= 0.05 ? `−${shown.toFixed(1)}` : "0.0";
      if (text.current && t !== lastText) text.current.textContent = lastText = t;
    };
    if (!playing) {
      draw();
      return;
    }
    return onFrame((_, dt) => {
      const gr = useSession.getState().reduction[device] ?? 0;
      // Attack instant, release at 24 dB/s, as the level meters.
      shown = gr >= shown ? gr : Math.max(gr, shown - RELEASE_DB * dt);
      draw();
    });
  }, [playing, device]);
  return (
    <div className="grm" data-hint="Gain reduction: how far the device is turning the signal down">
      <span ref={text} className="mono">
        0.0
      </span>
      <canvas ref={canvas} />
      <label>GR</label>
    </div>
  );
}

/** A row or grid of knobs for some of a device's params. `cols` is how
 * many sit in a row. */
export function Knobs<P extends DeviceParams>({
  device,
  params,
  defs,
  defaults,
  cols = 4,
}: {
  device: DeviceState;
  params: P;
  defs: ParamDef<string>[];
  defaults: object;
  cols?: 2 | 3 | 4;
}) {
  const set = paramSetter(device, params);
  const values = params as unknown as Record<string, number>;
  const resets = defaults as Record<string, number>;
  return (
    <div className={`kgrid c${cols}`}>
      {defs.map((d) => (
        <ParamKnob key={d.key} def={d} value={values[d.key]} reset={resets[d.key]} onValue={(v, done) => set(d.key as keyof P, v as P[keyof P], done)} />
      ))}
    </div>
  );
}

/** An on/off button for a yes-or-no param. */
export function Toggle<P extends DeviceParams>({
  device,
  params,
  name,
  label,
  hint,
}: {
  device: DeviceState;
  params: P;
  name: string;
  label: string;
  hint: string;
}) {
  const on = !!(params as unknown as Record<string, boolean>)[name];
  const set = paramSetter(device, params);
  return (
    <button className={on ? "on" : ""} onClick={() => set(name as keyof P, !on as P[keyof P], true)} data-hint={hint}>
      {label}
    </button>
  );
}

/** One value of a `Choice`. */
export interface ChoiceOption {
  v: string | number;
  label: string;
  hint: string;
}

/** A button per value of a param that is one of a few. `change` gives the
 * other settings that go with a value, if any. */
export function Choice<P extends DeviceParams>({
  device,
  params,
  name,
  options,
  cols = 1,
  change,
}: {
  device: DeviceState;
  params: P;
  name: string;
  options: ChoiceOption[];
  cols?: 1 | 2;
  change?: (v: ChoiceOption["v"]) => Partial<P>;
}) {
  const now = (params as unknown as Record<string, unknown>)[name];
  return (
    <div className={`tgl${cols === 2 ? " c2" : ""}`}>
      {options.map((o) => (
        <button
          key={o.v}
          className={o.v === now ? "on" : ""}
          onClick={() => o.v !== now && setDeviceParams(device, { ...params, [name]: o.v, ...change?.(o.v) } as P, false)}
          data-hint={o.hint}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
