/**
 * What device cards are built from: knobs in real units, on/off buttons
 * and the gain reduction meter. A device's own file in this folder lists
 * its params as `ParamDef`s and lays them out with these.
 */

import { useEffect, useRef } from "react";
import type { ControlInfo, DeviceKind, DeviceParams, DeviceState } from "@/lib/api";
import { travelOf, valueOf } from "@/lib/automation";
import { commitDrag, setDeviceParams } from "@/lib/chain-edit";
import { deviceControl, fmtControl } from "@/lib/controls";
import { clamp } from "@/lib/format";
import { onFrame } from "@/lib/frame-loop";
import { knobControl } from "@/lib/knob";
import { useAutomation } from "@/lib/use-automation";
import { useSession } from "@/stores/session-store";
import { type Concern, KnobField } from "@/ui/Knob";
import { setText, turnKnob } from "@/ui/knob-shape";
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

const UNITS: Record<ParamDef<string>["unit"], ControlInfo["unit"]> = {
  dB: "db",
  "dB span": "db_span",
  ms: "ms",
  s: "seconds",
  Hz: "hz",
  ":1": "ratio",
  "%": "percent",
  "x%": "percent",
  travel: "resonance",
};

/** The control as the engine has it, so a knob turns exactly as its
 * automation does. `ParamDef`'s own range stands in where there is no
 * engine (the design kit's page). */
function infoOf(kind: DeviceKind, d: ParamDef<string>): ControlInfo {
  return (
    deviceControl(kind, d.key) ?? {
      key: d.key,
      name: d.label,
      unit: UNITS[d.unit],
      min: d.min,
      max: d.max,
      scale: d.log ? "log" : "linear",
      automatable: false,
    }
  );
}

/** Rounds a dragged value to what its readout can show. */
function tidy(info: ControlInfo, v: number): number {
  const to = (step: number) => clamp(Math.round(v / step) * step, info.min, info.max);
  switch (info.unit) {
    case "hz":
      return to(v < 1000 ? 1 : 10);
    case "seconds":
    case "percent":
      return Math.round(v * 100) / 100;
    case "ms":
      return v < 10 ? Math.round(v * 100) / 100 : Math.round(v);
    case "resonance":
      return Math.round(v * 1000) / 1000;
    default:
      return Math.round(v * 10) / 10;
  }
}

/** Knob travel in 0..1, so log and linear params drag alike. */
const TRAVEL = { rate: 1 / 160, min: 0, max: 1, step: 0.05, res: 0.0005, detent: 0 };

export function ParamKnob<K extends string>({
  device,
  def,
  value,
  reset,
  onValue,
  size = KNOB.lg,
}: {
  device: DeviceState;
  def: ParamDef<K>;
  value: number;
  reset: number;
  onValue: (v: number, done: boolean) => void;
  size?: number;
}) {
  const info = infoOf(device.kind, def);
  const steps = def.choices && def.choices.length - 1;
  const frac = (v: number) => (steps ? choiceAt(def, v) / steps : travelOf(info, v));
  const at = (n: number) => (steps ? def.choices![Math.round(n * steps)].v : tidy(info, valueOf(info, n)));
  const text = (v: number) => (steps ? def.choices![choiceAt(def, v)].label : fmtControl(info, v));
  const auto = useAutomation({ type: "device_param", device: device.id, param: def.key }, value, def.label, (v, el) => {
    turnKnob(el.querySelector("svg"), frac(v));
    setText(el.querySelector(".kv"), text(v));
  });
  const set = (v: number, done: boolean) => {
    if (!auto.hold(v)) onValue(v, done);
  };
  const ctl = knobControl(() => frac(auto.read()), TRAVEL, (n, done) => set(at(n), done));
  return (
    <KnobField
      label={def.label}
      value={text(value)}
      f={frac(value)}
      size={size}
      concern={def.concern}
      control={ctl}
      onReset={() => set(reset, true)}
      hint={`${def.label} · ${def.hint} · drag up or down (Shift fine) · double-click resets`}
      live={auto}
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
        <ParamKnob key={d.key} device={device} def={d} value={values[d.key]} reset={resets[d.key]} onValue={(v, done) => set(d.key as keyof P, v as P[keyof P], done)} />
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
  const auto = useAutomation({ type: "device_param", device: device.id, param: name }, on ? 1 : 0, label, (v, el) => {
    el.firstElementChild!.classList.toggle("on", !!v);
  });
  const flip = () => {
    const next = !auto.read();
    if (!auto.hold(next ? 1 : 0)) set(name as keyof P, next as P[keyof P], true);
  };
  return (
    <span className="actl" ref={(el) => auto.attach(el)} onContextMenu={auto.onContextMenu}>
      <button className={on ? "on" : ""} onClick={flip} data-hint={auto.hint(hint)}>
        {label}
      </button>
      {auto.mark}
    </span>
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
  title,
  options,
  cols = 1,
  change,
}: {
  device: DeviceState;
  params: P;
  name: string;
  /** What the choice is called, in its automation menu. */
  title: string;
  options: ChoiceOption[];
  cols?: 1 | 2;
  change?: (v: ChoiceOption["v"]) => Partial<P>;
}) {
  const now = (params as unknown as Record<string, unknown>)[name];
  // Automation counts a choice by its place in the engine's list.
  const list = deviceControl(device.kind, name)?.choices ?? options.map((o) => ({ value: o.v, name: o.label }));
  const place = (v: unknown) => list.findIndex((c) => c.value === v);
  const auto = useAutomation({ type: "device_param", device: device.id, param: name }, place(now), title, (v, el) => {
    el.querySelectorAll("button[data-v]").forEach((b, i) => b.classList.toggle("on", place(options[i].v) === v));
  });
  const pick = (v: ChoiceOption["v"]) => {
    if (place(v) === auto.read() || auto.hold(place(v))) return;
    setDeviceParams(device, { ...params, [name]: v, ...change?.(v) } as P, false);
  };
  return (
    <div className={`tgl actl${cols === 2 ? " c2" : ""}`} ref={(el) => auto.attach(el)} onContextMenu={auto.onContextMenu}>
      {options.map((o) => (
        <button
          key={o.v}
          data-v={o.v}
          className={o.v === now ? "on" : ""}
          onClick={() => pick(o.v)}
          data-hint={auto.hint(o.hint)}
        >
          {o.label}
        </button>
      ))}
      {auto.mark}
    </div>
  );
}
