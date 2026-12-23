/** The Filter device's settings and response, as `dawg_core::fx::filter`. */

import type { FilterParams, FilterType } from "./api";
import { stagesResponse } from "./eq";

export const MIN_CUTOFF_HZ = 20;
export const MAX_CUTOFF_HZ = 20_000;
export const MIN_RESONANCE = 0.5;
export const MAX_RESONANCE = 12;

/** The cutoff where `type` lets everything through: a pass at the end of
 * its travel. Null for a band pass or a notch, which always filter. */
export function openCutoff(type: FilterType): number | null {
  return type === "low_pass" ? MAX_CUTOFF_HZ : type === "high_pass" ? MIN_CUTOFF_HZ : null;
}

/** Whether the filter changes nothing, as the engine's `is_open`. */
export function isOpen(p: FilterParams): boolean {
  return p.type === "low_pass" ? p.cutoffHz >= MAX_CUTOFF_HZ : p.type === "high_pass" && p.cutoffHz <= MIN_CUTOFF_HZ;
}

/** The filter's response in dB, ready to evaluate at any frequency. */
export function filterResponse(p: FilterParams, rate: number): (hz: number) => number {
  if (isOpen(p)) return () => 0;
  // 24 dB is a Butterworth pair sharing the resonance, as the engine's
  // `damping`.
  const s = Math.sqrt(p.q * Math.SQRT2);
  const qs = p.slope > 18 ? [0.5411961 * s, 1.30656296 * s] : [p.q];
  return stagesResponse(p.type, p.cutoffHz, qs, rate);
}
