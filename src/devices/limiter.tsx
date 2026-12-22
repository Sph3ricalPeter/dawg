import type { LimiterParams } from "@/lib/api";
import { paramsOf } from "@/lib/mixer";
import { GrMeter, Knobs, type ParamDef } from "./kit";
import type { DeviceDef } from "./types";

const LIMIT: ParamDef<keyof LimiterParams>[] = [
  { key: "gainDb", label: "Gain", min: -12, max: 36, unit: "dB", concern: "vol", hint: "Level into the limiter: push it for loudness" },
  { key: "ceilingDb", label: "Ceiling", min: -24, max: 0, unit: "dB", concern: "vol", hint: "Nothing leaves louder than this" },
  { key: "releaseMs", label: "Release", min: 1, max: 2000, log: true, unit: "ms", concern: "time", hint: "How fast the level comes back; the length of the pump when ducking" },
  {
    key: "lookaheadMs",
    label: "Lookahead",
    min: 0,
    max: 10,
    unit: "ms",
    concern: "time",
    hint: "Sees peaks coming, for a smoother catch. Delays this channel by the same time; 0 adds no delay",
  },
];
const DUCK: ParamDef<keyof LimiterParams>[] = [
  { key: "thresholdDb", label: "Threshold", min: -60, max: 0, unit: "dB", concern: "vol", hint: "Sidechain level where ducking starts: lower ducks sooner and deeper" },
  { key: "attackMs", label: "Attack", min: 0.1, max: 100, log: true, unit: "ms", concern: "time", hint: "How fast it ducks when the sidechain hits" },
  { key: "depthDb", label: "Depth", min: 0, max: 60, unit: "dB span", concern: "vol", hint: "The most it ducks by" },
];
const LIMITER_DEFAULT: LimiterParams = { gainDb: 0, ceilingDb: -0.3, releaseMs: 120, lookaheadMs: 0, thresholdDb: -30, attackMs: 2, depthDb: 24 };

export const limiter: DeviceDef<"limiter"> = {
  kind: "limiter",
  name: "Limiter",
  hint: "Hold the level under a ceiling; with a sidechain it ducks to another channel, like a kick",
  defaults: LIMITER_DEFAULT,
  active: () => true,
  sidechain: "Sidechain input: pick a channel (a kick, say) and this limiter ducks the volume whenever it hits. The sidechain is never heard through it",
  Body: ({ device }) => {
    const p = paramsOf(device);
    const keyed = device.sidechain != null;
    return (
      <div className="cbody">
        <div className="kcol">
          <Knobs device={device} params={p} defs={LIMIT} defaults={LIMITER_DEFAULT} />
          <div
            className={`kgroup${keyed ? "" : " idle"}`}
            data-hint={keyed ? "Ducking: the sidechain channel pulls this one down" : "Ducking: pick a channel under Sidechain in the title to use these"}
          >
            <span className="kcap">Duck</span>
            <Knobs device={device} params={p} defs={DUCK} defaults={LIMITER_DEFAULT} cols={3} />
          </div>
        </div>
        <GrMeter device={device.id} />
      </div>
    );
  },
};
