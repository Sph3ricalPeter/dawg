import type { ReverbParams } from "@/lib/api";
import { paramsOf } from "@/lib/mixer";
import { Knobs, type ParamDef } from "./kit";
import type { DeviceDef } from "./types";

const REVERB: ParamDef<keyof ReverbParams>[] = [
  { key: "size", label: "Size", min: 0, max: 1, unit: "%", concern: "time", hint: "How big the room is" },
  { key: "decayS", label: "Decay", min: 0.1, max: 20, log: true, unit: "s", concern: "time", hint: "How long the tail takes to die away" },
  { key: "predelayMs", label: "Pre-delay", min: 0, max: 250, unit: "ms", concern: "time", hint: "A gap before the reverb starts, so the dry sound stays clear" },
  { key: "dampHz", label: "Damping", min: 500, max: 20_000, log: true, unit: "Hz", concern: "time", hint: "Highs above this die away sooner: lower is darker" },
  { key: "lowCutHz", label: "Low cut", min: 20, max: 2000, log: true, unit: "Hz", concern: "time", hint: "Keeps lows below this out of the reverb, so it doesn't get muddy" },
  { key: "mix", label: "Mix", min: 0, max: 1, unit: "%", concern: "vol", hint: "Dry and reverb blend. On a return channel fed by sends, use 100%" },
];
const REVERB_DEFAULT: ReverbParams = { mix: 0.25, size: 0.5, decayS: 2, predelayMs: 10, dampHz: 6000, lowCutHz: 150 };

export const reverb: DeviceDef<"reverb"> = {
  kind: "reverb",
  name: "Reverb",
  hint: "Put the sound in a room; on a return channel, set Mix to 100%",
  defaults: REVERB_DEFAULT,
  active: (d) => d.mix > 0,
  Body: ({ device }) => (
    <div className="cbody">
      <Knobs device={device} params={paramsOf(device)} defs={REVERB} defaults={REVERB_DEFAULT} cols={3} />
    </div>
  ),
};
