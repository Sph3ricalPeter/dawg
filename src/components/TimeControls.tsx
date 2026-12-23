import { useLayoutEffect, useRef, useState } from "react";
import { fmtTime } from "@/lib/format";
import { fmtBars, parsePosition, SNAPS, type Units } from "@/lib/grid";
import { startDrag } from "@/lib/drag";
import { onFrame } from "@/lib/frame-loop";
import { gridOf, playClock, useSession } from "@/stores/session-store";
import { useDismiss } from "@/ui/dismiss";
import { setText } from "@/ui/knob-shape";
import { Menu, MenuItem, MenuLabel, MenuSep } from "@/ui/Menu";

/** The playhead readout: bars (with seconds under) or time. Double-click to
 * type a position like 5.1.1 or 0:12.5. While playing it reads the clock the
 * playheads do and writes its text itself, so nothing re-renders. */
export function Lcd() {
  const session = useSession((s) => s.session);
  const live = useSession((s) => s.playing && !s.scrubbing);
  // Only followed while stopped or scrubbing; while playing the clock is.
  const still = useSession((s) => (s.playing && !s.scrubbing ? 0 : s.playhead));
  const units = useSession((s) => gridOf(s).units);
  // The position typing starts from, while one is being typed.
  const [typing, setTyping] = useState<string | null>(null);
  const big = useRef<HTMLSpanElement>(null);
  const small = useRef<HTMLSpanElement>(null);
  const rate = session?.rate ?? 48_000;
  const bpm = session?.bpm ?? 120;
  const bars = units === "bars";
  useLayoutEffect(() => {
    if (typing !== null) return;
    const show = (frame: number) => {
      const time = fmtTime(frame / rate);
      setText(big.current, bars ? fmtBars(frame, rate, bpm) : time);
      setText(small.current, time);
    };
    if (!live) {
      show(still);
      return;
    }
    show(playClock.read());
    return onFrame((now) => show(playClock.read(now)));
  }, [live, still, rate, bpm, bars, typing]);
  const type = () => {
    const at = live ? playClock.read() : still;
    setTyping(bars ? fmtBars(at, rate, bpm) : fmtTime(at / rate));
  };
  const go = (text: string) => {
    setTyping(null);
    const f = parsePosition(text, rate, bpm, units);
    if (f === null) {
      if (text.trim()) useSession.getState().showToast(`"${text}" isn't a position: try 5.1.1 or 0:12.5`, { error: true });
      return;
    }
    useSession.getState().setPlayhead(f);
  };
  return (
    <div
      className={`lcd${bars ? " bars" : ""}`}
      data-tip="Playhead position · double-click to type one, like 5.1.1 or 0:12.5"
      onDoubleClick={() => session && type()}
    >
      {typing !== null ? (
        <input
          className="lcdin"
          autoFocus
          defaultValue={typing}
          onFocus={(e) => e.target.select()}
          onBlur={(e) => go(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") (e.target as HTMLInputElement).blur();
            if (e.key === "Escape") setTyping(null);
            e.stopPropagation();
          }}
        />
      ) : (
        <>
          <span className="big" ref={big} />
          {bars && <span className="small" ref={small} />}
        </>
      )}
    </div>
  );
}

/** Tempo: drag up or down (Shift fine, Ctrl whole BPM), double-click to
 * type. Only in projects; a scratch session counts in seconds. */
export function Bpm() {
  const bpm = useSession((s) => (s.draft?.kind === "tempo" ? s.draft.bpm : (s.session?.bpm ?? 120)));
  const [typing, setTyping] = useState(false);
  const store = useSession.getState;
  const onDown = (e: React.PointerEvent) => {
    if (typing) return;
    const b0 = bpm;
    let v = b0;
    startDrag(e, {
      lock: true,
      move: (_dx, dy, ev) => {
        const raw = b0 - dy * (ev.shiftKey ? 0.05 : 0.5);
        v = Math.min(999, Math.max(20, ev.ctrlKey ? Math.round(raw) : Math.round(raw * 100) / 100));
        store().drag({ type: "set_tempo", bpm: v }, { kind: "tempo", bpm: v });
      },
      end: (moved) => {
        if (moved) void store().commit();
      },
    });
  };
  return (
    <span className="field" data-hint="Tempo for the bars-and-beats grid · drag up/down (Shift fine, Ctrl whole BPM) · double-click to type">
      BPM
      {typing ? (
        <input
          className="well bpmin"
          autoFocus
          defaultValue={bpm.toFixed(2)}
          onFocus={(e) => e.target.select()}
          onBlur={(e) => {
            setTyping(false);
            const v = parseFloat(e.target.value);
            if (Number.isFinite(v)) void store().apply({ type: "set_tempo", bpm: Math.min(999, Math.max(20, v)) });
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") (e.target as HTMLInputElement).blur();
            if (e.key === "Escape") setTyping(false);
            e.stopPropagation();
          }}
        />
      ) : (
        <span className="well" onPointerDown={onDown} onDoubleClick={() => setTyping(true)}>
          {bpm.toFixed(2)}
        </span>
      )}
    </span>
  );
}

/** Timeline settings: snap, envelope editing and (in a project) units. */
export function TimelineMenu() {
  const session = useSession((s) => s.session);
  const units = useSession((s) => gridOf(s).units);
  const snap = useSession((s) => gridOf(s).snap);
  const g = { units, snap };
  const envEdit = useSession((s) => s.envEdit);
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useDismiss(open, ref, () => setOpen(false));
  const store = useSession.getState;
  const label = SNAPS.find((s) => s.v === g.snap)?.label ?? "Off";
  const item = (text: string, on: boolean, run: () => void, keys = "", radio = true) => (
    <MenuItem key={text} label={text} checked={on} radio={radio} keys={keys} run={run} close={() => setOpen(false)} />
  );
  return (
    <div className="tg tlwrap" ref={ref}>
      <button
        className={`tb tlset${open ? " on" : ""}`}
        disabled={!session}
        onClick={() => setOpen(!open)}
        data-tip={`Timeline settings · snap ${label.toLowerCase()} · envelope editing ${envEdit ? "on" : "off"}`}
      >
        <span>Snap {label}</span>
        {!envEdit && <span className="tlenv">Env off</span>}
        <span className="car">▾</span>
      </button>
      {open && (
        <Menu className="tlmenu">
          <MenuLabel>Snap{session?.scratch ? " (this file)" : ""} · hold Alt to bypass</MenuLabel>
          {SNAPS.map((s) => item(s.label, g.snap === s.v, () => store().setSnap(s.v)))}
          <MenuSep />
          {item("Envelope editing", envEdit, () => store().toggleEnvEdit(), "E", false)}
          {!session?.scratch && (
            <>
              <MenuSep />
              <MenuLabel>Show positions in</MenuLabel>
              {(["bars", "time"] as Units[]).map((u) =>
                item(u === "bars" ? "Bars and beats" : "Minutes and seconds", g.units === u, () => store().setUnits(u)),
              )}
            </>
          )}
        </Menu>
      )}
    </div>
  );
}
