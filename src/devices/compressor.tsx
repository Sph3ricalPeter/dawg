import type { CompParams } from "@/lib/api";
import { paramsOf } from "@/lib/mixer";
import { GrMeter, Knobs, type ParamDef } from "./kit";
import type { DeviceDef } from "./types";

const COMP: ParamDef<keyof CompParams>[] = [
  { key: "thresholdDb", label: "Threshold", min: -60, max: 0, unit: "dB", concern: "vol", hint: "Level where it starts to compress" },
  { key: "ratio", label: "Ratio", min: 1, max: 20, log: true, unit: ":1", concern: "time", hint: "How hard it pushes down over the threshold" },
  { key: "attackMs", label: "Attack", min: 0.05, max: 200, log: true, unit: "ms", concern: "time", hint: "How fast it clamps down" },
  { key: "releaseMs", label: "Release", min: 5, max: 2000, log: true, unit: "ms", concern: "time", hint: "How fast it lets go" },
  { key: "kneeDb", label: "Knee", min: 0, max: 24, unit: "dB span", concern: "time", hint: "Softens the turn at the threshold" },
  { key: "makeupDb", label: "Makeup", min: -12, max: 24, unit: "dB", concern: "vol", hint: "Gain after compression" },
  { key: "mix", label: "Mix", min: 0, max: 1, unit: "%", concern: "time", hint: "Dry and compressed blend (parallel compression)" },
];
const COMP_DEFAULT: CompParams = { thresholdDb: -18, ratio: 3, attackMs: 10, releaseMs: 100, kneeDb: 6, makeupDb: 0, mix: 1 };

export const compressor: DeviceDef<"compressor"> = {
  kind: "compressor",
  name: "Compressor",
  hint: "Even out the level; can duck to another channel (sidechain)",
  defaults: COMP_DEFAULT,
  active: (d) => d.mix > 0,
  sidechain: "Sidechain input: let another channel drive this compressor",
  Body: ({ device }) => (
    <div className="cbody">
      <Knobs device={device} params={paramsOf(device)} defs={COMP} defaults={COMP_DEFAULT} />
      <GrMeter device={device.id} />
    </div>
  ),
};
