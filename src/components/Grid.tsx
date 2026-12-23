import { gridLines } from "@/lib/grid";
import { gridOf, useSession, type View } from "@/stores/session-store";

/** The lane's vertical grid behind the clips: the ruler's ticks, stronger
 * on bars (or on the labelled seconds in time mode). */
export function Grid({ view, width }: { view: View; width: number }) {
  const rate = useSession((s) => s.session?.rate ?? 0);
  const bpm = useSession((s) => s.session?.bpm ?? 120);
  const units = useSession((s) => gridOf(s).units);
  if (!rate || width <= 0) return null;
  const { strong, weak } = gridLines(units, rate, bpm, view.start, view.fpp, width);
  // Half-pixel x keeps each 1 px line crisp.
  const d = (xs: number[]) => xs.map((x) => `M${Math.round(x) + 0.5} 0V1`).join("");
  return (
    <svg className="lgrid" width={width} height="100%" viewBox={`0 0 ${width} 1`} preserveAspectRatio="none">
      <path d={d(weak)} className="beat" />
      <path d={d(strong)} className="bar" />
    </svg>
  );
}
