import type { UtilityParams } from "@/lib/api";
import { paramsOf } from "@/lib/mixer";
import { Knobs, type ParamDef, Toggle } from "./kit";
import type { DeviceDef } from "./types";

const UTIL: ParamDef<"gainDb" | "width">[] = [
  { key: "gainDb", label: "Gain", min: -48, max: 24, unit: "dB", concern: "vol", hint: "Level before the fader" },
  { key: "width", label: "Width", min: 0, max: 2, unit: "x%", concern: "pan", hint: "Stereo width: 0% mono, 100% as is, 200% twice as wide" },
];
const UTIL_DEFAULT: UtilityParams = { gainDb: 0, width: 1, mono: false, flipL: false, flipR: false, dc: false };

export const utility: DeviceDef<"utility"> = {
  kind: "utility",
  name: "Utility",
  hint: "Gain, stereo width, mono, phase flip and a DC filter",
  defaults: UTIL_DEFAULT,
  active: (d) => d.gainDb !== 0 || d.width !== 1 || d.mono || d.flipL || d.flipR || d.dc,
  Body: ({ device }) => {
    const p = paramsOf(device);
    const t = { device, params: p };
    return (
      <div className="cbody">
        <Knobs device={device} params={p} defs={UTIL} defaults={UTIL_DEFAULT} cols={2} />
        <div className="tgl">
          <Toggle {...t} name="mono" label="Mono" hint="Sums left and right to mono" />
          <Toggle {...t} name="flipL" label="Ø Left" hint="Flips the left channel's phase" />
          <Toggle {...t} name="flipR" label="Ø Right" hint="Flips the right channel's phase" />
          <Toggle {...t} name="dc" label="DC" hint="Removes DC offset (a very low cut)" />
        </div>
      </div>
    );
  },
};
