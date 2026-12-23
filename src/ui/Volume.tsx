import { type ReactNode, useState } from "react";
import { clamp, fmtDb, MIN_GAIN_DB } from "@/lib/format";
import { knobControl, parseDb, volKnobFrac } from "@/lib/knob";
import { Knob } from "./Knob";
import type { Live } from "./live";

/** The volume knob's travel; the bottom of it is off (−∞). */
export const VOL_MIN = -48;
export const VOL_MAX = 6;
/** Typing can go past the knob's top. */
const VOL_TYPE_MAX = 12;
const DRAG = { rate: 0.25, min: VOL_MIN, max: VOL_MAX, step: 1, res: 0.1, detent: 0.3 };

/** A small text field for typing a value in place of a knob readout. */
export function TypeIn({ value, onDone }: { value: string; onDone: (text: string | null) => void }) {
  return (
    <input
      className="ktype"
      autoFocus
      defaultValue={value}
      onFocus={(e) => e.target.select()}
      onBlur={(e) => onDone(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === "Enter") (e.target as HTMLInputElement).blur();
        if (e.key === "Escape") onDone(null);
        e.stopPropagation();
      }}
    />
  );
}

/** The one volume control, for the master and every track: the knob, then
 * the value with "dB", with a level meter before or after it. Drag or wheel
 * anywhere on it (Shift fine, Ctrl 1 dB steps), double-click the knob for
 * 0 dB, double-click the number to type. `onDrag` gets each value and
 * `done` on release; `onSet` is a one-off change (reset, typed value).
 * `live` is for a level that can be automated, as `KnobField`'s. */
export function Volume({
  db,
  onDrag,
  onSet,
  hint,
  before,
  after,
  className = "",
  live,
}: {
  db: number;
  onDrag: (db: number, done: boolean) => void;
  onSet: (db: number) => void;
  hint: string;
  before?: ReactNode;
  after?: ReactNode;
  className?: string;
  live?: Live;
}) {
  // The level it had when typing began, while a value is being typed.
  const [typedFrom, setTyping] = useState<number | null>(null);
  // While automated, the level its curve has it at.
  const now = () => (live ? live.read() : db);
  const { ref, onPointerDown } = knobControl(() => Math.max(VOL_MIN, now()), DRAG, (v, done) =>
    onDrag(v <= VOL_MIN ? MIN_GAIN_DB : v, done),
  );
  const onText = (e: React.SyntheticEvent) => !!(e.target as HTMLElement).closest(".vv, .ktype");
  return (
    <div
      className={`vol ${className}`}
      data-hint={(live ? live.hint : (t: string) => t)(`${hint} · drag up/down (Shift fine, Ctrl 1 dB steps) · double-click the number to type, the knob to reset`)}
      ref={(el) => {
        ref(el);
        live?.attach(el);
      }}
      onContextMenu={live?.onContextMenu}
      onPointerDown={(e) => {
        if (!onText(e)) onPointerDown(e);
      }}
      onDoubleClick={(e) => {
        if (!onText(e)) onSet(0);
      }}
    >
      {before}
      <span className="vk">
        <Knob f={volKnobFrac(db)} />
        {live?.mark}
      </span>
      {typedFrom !== null ? (
        <TypeIn
          value={fmtDb(typedFrom, false).replace("dB", "")}
          onDone={(t) => {
            setTyping(null);
            if (t === null) return;
            const v = parseDb(t);
            if (v === -Infinity) onSet(MIN_GAIN_DB);
            else if (Number.isFinite(v)) onSet(clamp(v, VOL_MIN, VOL_TYPE_MAX));
          }}
        />
      ) : (
        <span className="vv" onDoubleClick={() => setTyping(now())}>
          {fmtDb(db, false)}
        </span>
      )}
      {after}
    </div>
  );
}
