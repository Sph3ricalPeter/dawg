import type { FilterParams, FilterType } from "@/lib/api";
import { isOpen, MAX_CUTOFF_HZ, MAX_RESONANCE, MIN_CUTOFF_HZ, MIN_RESONANCE, openCutoff } from "@/lib/filter";
import { paramsOf } from "@/lib/mixer";
import { FilterGraph } from "./FilterGraph";
import { Choice, type ChoiceOption, Knobs, type ParamDef } from "./kit";
import type { DeviceDef } from "./types";

const KNOBS: ParamDef<keyof FilterParams>[] = [
  {
    key: "cutoffHz",
    label: "Cutoff",
    min: MIN_CUTOFF_HZ,
    max: MAX_CUTOFF_HZ,
    log: true,
    unit: "Hz",
    concern: "time",
    hint: "Where it starts to cut. A low pass all the way up and a high pass all the way down change nothing",
  },
  {
    key: "q",
    label: "Resonance",
    min: MIN_RESONANCE,
    max: MAX_RESONANCE,
    log: true,
    unit: "travel",
    concern: "time",
    hint: "A peak at the cutoff; a band pass and a notch get narrower",
  },
];
const TYPES: ChoiceOption[] = [
  { v: "low_pass", label: "Low pass", hint: "Keeps the lows, cuts above the cutoff" },
  { v: "high_pass", label: "High pass", hint: "Keeps the highs, cuts below the cutoff" },
  { v: "band_pass", label: "Band pass", hint: "Keeps only what is around the cutoff" },
  { v: "notch", label: "Notch", hint: "Cuts only what is around the cutoff" },
];
const SLOPES: ChoiceOption[] = [
  { v: 12, label: "12 dB", hint: "Slope: 12 dB per octave, gentler" },
  { v: 24, label: "24 dB", hint: "Slope: 24 dB per octave, steeper" },
];
const FILTER_DEFAULT: FilterParams = { type: "low_pass", cutoffHz: MAX_CUTOFF_HZ, q: Math.SQRT1_2, slope: 12 };

export const filter: DeviceDef<"filter"> = {
  kind: "filter",
  name: "Filter",
  hint: "One low pass, high pass, band pass or notch, made for sweeps",
  defaults: FILTER_DEFAULT,
  active: (d) => !isOpen(d),
  Body: ({ device, color }) => {
    const p = paramsOf(device);
    // A reset opens the filter: for a high pass that's the low end.
    const defaults = { ...FILTER_DEFAULT, cutoffHz: openCutoff(p.type) ?? FILTER_DEFAULT.cutoffHz };
    // A fully open pass stays open as the other one, rather than cutting
    // everything.
    const change = (v: ChoiceOption["v"]) => {
      const open = openCutoff(v as FilterType);
      return isOpen(p) && open !== null ? { cutoffHz: open } : {};
    };
    return (
      <div className="cbody fltbody" style={{ ["--c" as string]: color }}>
        <FilterGraph device={device} color={color} reset={{ cutoffHz: defaults.cutoffHz, q: defaults.q }} />
        <div className="fltrow">
          <Choice device={device} params={p} name="type" title="Type" options={TYPES} cols={2} change={change} />
          <Knobs device={device} params={p} defs={KNOBS} defaults={defaults} cols={2} />
          <Choice device={device} params={p} name="slope" title="Slope" options={SLOPES} />
        </div>
      </div>
    );
  },
};
