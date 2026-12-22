import type { DelayParams } from "@/lib/api";
import { paramsOf } from "@/lib/mixer";
import { Knobs, type ParamDef, Toggle } from "./kit";
import type { DeviceDef } from "./types";

/** Note lengths in quarter notes: T is a triplet, D is dotted. */
const DIVISIONS = [
  { v: 0.125, label: "1/32" },
  { v: 1 / 6, label: "1/16 T" },
  { v: 0.25, label: "1/16" },
  { v: 1 / 3, label: "1/8 T" },
  { v: 0.375, label: "1/16 D" },
  { v: 0.5, label: "1/8" },
  { v: 2 / 3, label: "1/4 T" },
  { v: 0.75, label: "1/8 D" },
  { v: 1, label: "1/4" },
  { v: 1.5, label: "1/4 D" },
  { v: 2, label: "1/2" },
  { v: 3, label: "1/2 D" },
  { v: 4, label: "1 bar" },
];

const BEATS: ParamDef<keyof DelayParams> = {
  key: "beats",
  label: "Time",
  min: 0.125,
  max: 4,
  unit: "x%",
  concern: "time",
  hint: "Echo spacing as a note length at the project's tempo (T triplet, D dotted)",
  choices: DIVISIONS,
};
const TIME: ParamDef<keyof DelayParams> = { key: "timeMs", label: "Time", min: 1, max: 3000, log: true, unit: "ms", concern: "time", hint: "Echo spacing" };
const REST: ParamDef<keyof DelayParams>[] = [
  { key: "feedback", label: "Feedback", min: 0, max: 0.95, unit: "%", concern: "time", hint: "How much of each echo feeds the next: more is more repeats" },
  { key: "mix", label: "Mix", min: 0, max: 1, unit: "%", concern: "vol", hint: "Dry and echo blend. On a return channel fed by sends, use 100%" },
  { key: "highCutHz", label: "High cut", min: 500, max: 20_000, log: true, unit: "Hz", concern: "time", hint: "Each repeat loses the highs above this: lower is darker" },
  { key: "lowCutHz", label: "Low cut", min: 20, max: 2000, log: true, unit: "Hz", concern: "time", hint: "Each repeat loses the lows below this: higher is thinner" },
];
const DELAY_DEFAULT: DelayParams = { sync: true, beats: 0.75, timeMs: 350, feedback: 0.4, mix: 0.25, pingPong: false, highCutHz: 8000, lowCutHz: 150 };

export const delay: DeviceDef<"delay"> = {
  kind: "delay",
  name: "Delay",
  hint: "Echoes in time with the tempo, or at a free time; ping pong bounces them left and right",
  defaults: DELAY_DEFAULT,
  active: (d) => d.mix > 0,
  Body: ({ device }) => {
    const p = paramsOf(device);
    const t = { device, params: p };
    return (
      <div className="cbody">
        <Knobs device={device} params={p} defs={[p.sync ? BEATS : TIME, ...REST]} defaults={DELAY_DEFAULT} cols={3} />
        <div className="tgl">
          <Toggle {...t} name="sync" label="Sync" hint="Follow the project's tempo: Time is a note length. Off: Time is in milliseconds" />
          <Toggle {...t} name="pingPong" label="Ping pong" hint="Echoes bounce between left and right" />
        </div>
      </div>
    );
  },
};
