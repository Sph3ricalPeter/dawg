import type { KnobControl } from "@/lib/knob";
import { knobShape } from "./knob-shape";
import type { Live } from "./live";
import { KNOB } from "./tokens";

/** The mockup's arc knob. `f` is 0..1, or -1..1 when `bipolar` (centred).
 * `color` names its concern: `var(--k-vol)` level, `var(--k-pan)` stereo,
 * `var(--k-time)` time and shape. */
export function Knob({
  f,
  bipolar = false,
  size = KNOB.md,
  color = "var(--knob)",
}: {
  f: number;
  bipolar?: boolean;
  size?: number;
  color?: string;
}) {
  const sw = size > 30 ? 2.6 : size > 20 ? 2.4 : 2;
  const s = knobShape(f, bipolar, size);
  // `turnKnob` finds the arc and the pointer by their places here.
  return (
    <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}>
      <path d={s.track} fill="none" stroke="var(--knob-track)" strokeWidth={sw} />
      <path d={s.arc} fill="none" stroke={color} strokeWidth={sw} />
      <line x1={s.x1} y1={s.y1} x2={s.x2} y2={s.y2} stroke={color} strokeWidth={sw} strokeLinecap="round" />
    </svg>
  );
}

export type Concern = "vol" | "pan" | "time";

/** A knob with its value and name: the one labelled knob, for device
 * params, clip settings and EQ bands. `control` comes from `knobControl`
 * (drag and wheel); double-click calls `onReset`. "stack" puts the value
 * and then the name under the knob; "side" puts the name over the value,
 * right of the knob, where a row is short. `live` is for a control that can
 * be automated (`lib/use-automation.tsx`): its menu, its mark, and the
 * element its curve is painted on. */
export function KnobField({
  label,
  value,
  f,
  bipolar = false,
  size = KNOB.lg,
  concern = "vol",
  control,
  onReset,
  hint,
  layout = "stack",
  live,
}: {
  label: string;
  value: string;
  f: number;
  bipolar?: boolean;
  size?: number;
  concern?: Concern;
  control: KnobControl;
  onReset?: () => void;
  hint: string;
  layout?: "stack" | "side";
  live?: Live;
}) {
  const knob = <Knob f={f} bipolar={bipolar} size={size} color={`var(--k-${concern})`} />;
  return (
    <div
      className={`kf ${layout}`}
      onPointerDown={control.onPointerDown}
      ref={(el) => {
        control.ref(el);
        live?.attach(el);
      }}
      onContextMenu={live?.onContextMenu}
      onDoubleClick={onReset}
      data-hint={live ? live.hint(hint) : hint}
    >
      {knob}
      {live?.mark}
      {layout === "stack" ? (
        <>
          <b className="kv">{value}</b>
          <label className="kl">{label}</label>
        </>
      ) : (
        <div>
          <div className="kl">{label}</div>
          <div className="kv">{value}</div>
        </div>
      )}
    </div>
  );
}
