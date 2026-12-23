import { useState } from "react";
import type { AutoClipState, AutoLaneState } from "@/lib/api";
import { travelOf, valueOf } from "@/lib/automation";
import { channelColor, controlInfo, fmtAt, fmtControl, parseControl, targetChannel } from "@/lib/controls";
import { clamp, fmtTime } from "@/lib/format";
import { beatFrames, parsePosition } from "@/lib/grid";
import { under } from "@/lib/popup";
import { openControlMenu } from "@/stores/control-menu";
import { gridOf, MIN_LEN, useSession } from "@/stores/session-store";
import { Button } from "@/ui/Button";
import { MenuItem } from "@/ui/Menu";

/** A value typed in place; `set` returns false for one it can't read. */
function Field({ label, value, hint, set }: { label: string; value: string; hint: string; set: (text: string) => boolean }) {
  const [text, setText] = useState<string | null>(null);
  return (
    <div className="irow">
      <span className="k">{label}</span>
      <input
        className="fld"
        aria-label={label}
        value={text ?? value}
        data-hint={hint}
        onFocus={(e) => {
          setText(value);
          e.target.select();
        }}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => {
          if (text !== null && text.trim() !== value && !set(text)) useSession.getState().showToast(`"${text}" isn't a value for ${label}`, { error: true });
          setText(null);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") (e.target as HTMLInputElement).blur();
          // Escape is the panel's, which closes without a change.
          e.stopPropagation();
        }}
      />
    </div>
  );
}

/** What the clip settings show for a clip of automation: the control it
 * drives, where it is, and the selected point's time and value. */
export function AutoClipPanel({ clip, lane, close }: { clip: AutoClipState; lane: AutoLaneState; close: () => void }) {
  const session = useSession((s) => s.session)!;
  const bars = useSession((s) => gridOf(s).units === "bars");
  const index = useSession((s) => (s.autoPoint?.clip === clip.id ? s.autoPoint.index : null));
  const store = useSession.getState;
  const { rate, bpm } = session;
  const info = controlInfo(session, clip.target);
  const point = index === null ? undefined : clip.points[index];
  const at = (text: string) => parsePosition(text, rate, bpm, bars ? "bars" : "time");
  const beat = beatFrames(rate, bpm);

  const setPoint = (p: { at?: number; value?: number }) => {
    const points = clip.points.map((q, i) => (i === index ? { ...q, ...p } : q));
    void store().apply({ type: "set_automation", clip: clip.id, points });
  };

  return (
    <>
      <div className="isec">
        <h4>Automation clip</h4>
        <div className="idn" style={{ ["--c" as string]: channelColor(session, targetChannel(session, clip.target)) }}>
          <span className="sw" />
          <span className="n">{clip.name}</span>
        </div>
        <div className="irow">
          <span className="k">Control</span>
          <Button
            small
            data-hint="Pick another control for this clip to drive; its curve stays"
            onClick={(e) =>
              openControlMenu({
                kind: "pick",
                title: "Automate instead",
                channel: targetChannel(session, clip.target),
                at: under(e.currentTarget),
                pick: (target) => void store().apply({ type: "set_automation_target", clip: clip.id, target }),
              })
            }
          >
            Change… ▾
          </Button>
        </div>
        <Field
          label="Start"
          value={fmtAt(clip.start)}
          hint="Where the clip starts · type a position like 5.1.1 or 0:12.5"
          set={(t) => {
            const start = at(t);
            if (start !== null) void store().apply({ type: "move_automation", clip: clip.id, start, lane: lane.id });
            return start !== null;
          }}
        />
        <Field
          label="Length"
          value={bars ? `${Math.round((clip.length / beat) * 100) / 100} beats` : fmtTime(clip.length / rate)}
          hint={bars ? "How long the clip is · type beats, or seconds like 2.5 s" : "How long the clip is · type seconds"}
          set={(t) => {
            const n = parseFloat(t);
            const frames = bars && !/\ds|\d\s+s/i.test(t) ? n * beat : (parsePosition(t.replace(/\s*s$/i, ""), rate, bpm, "time") ?? NaN);
            if (!(frames > 0)) return false;
            void store().apply({ type: "trim_automation", clip: clip.id, start: clip.start, length: Math.max(MIN_LEN, Math.round(frames)) });
            return true;
          }}
        />
      </div>
      <div className="isec">
        <h4>Point</h4>
        {point && info ? (
          <>
            <Field
              label="Time"
              value={fmtAt(clip.start + point.at - clip.offset)}
              hint="Where the point is on the timeline · it stays between its neighbours"
              set={(t) => {
                const f = at(t);
                if (f === null) return false;
                const lo = Math.max(clip.offset, index! > 0 ? clip.points[index! - 1].at + 1 : 0);
                const hi = Math.min(clip.offset + clip.length, index! < clip.points.length - 1 ? clip.points[index! + 1].at - 1 : Infinity);
                setPoint({ at: clamp(clip.offset + f - clip.start, lo, Math.max(lo, hi)) });
                return true;
              }}
            />
            <Field
              label="Value"
              value={fmtControl(info, valueOf(info, point.value))}
              hint={`${info.name}, ${fmtControl(info, info.min)} to ${fmtControl(info, info.max)}`}
              set={(t) => {
                const v = parseControl(info, t);
                if (v !== null) setPoint({ value: travelOf(info, v) });
                return v !== null;
              }}
            />
          </>
        ) : (
          <div className="dim">Click a point on the curve to type its time and value.</div>
        )}
      </div>
      <div className="isec acts">
        <MenuItem label="Duplicate" keys="Ctrl+B" close={close} run={() => void store().duplicateSelected()} />
        <MenuItem label="Split at playhead" keys="Ctrl+E" close={close} run={() => void store().splitAtPlayhead()} />
        <MenuItem label="Delete" keys="Del" close={close} run={() => void store().deleteClips([clip.id])} />
      </div>
    </>
  );
}
