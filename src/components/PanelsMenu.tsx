import { useRef, useState } from "react";
import { MASTER } from "@/lib/api";
import { PANELS, PRESETS, type PresetName } from "@/lib/layout";
import { useBrowser } from "@/stores/browser-store";
import { useLayout } from "@/stores/layout-store";
import { useSession } from "@/stores/session-store";
import { ToolButton } from "@/ui/Button";
import { Menu, MenuItem, MenuLabel, MenuSep } from "@/ui/Menu";
import { useDismiss } from "@/ui/dismiss";

/** The title bar's Panels dropdown: a show/hide toggle for every panel of
 * the dock, and the layout presets. Toggles leave the menu open so several
 * can be flipped in one go; Esc or a click outside closes it. */
export function PanelsMenu() {
  const session = useSession((s) => s.session);
  const scratch = !!session?.scratch;
  const browserOpen = useBrowser((s) => (scratch ? s.openScratch : s.open));
  const mixerOpen = useSession((s) => s.mixerOpen && !!s.session);
  const chainOpen = useSession(
    (s) => s.chainOpen && s.channel !== null && (s.channel === MASTER || !!s.session?.tracks.some((t) => t.id === s.channel)),
  );
  const preset = useLayout((s) => s.preset);
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const close = () => setOpen(false);
  useDismiss(open, ref, close);

  const toggleChain = () => {
    const s = useSession.getState();
    if (chainOpen) return s.setChainOpen(false);
    // With no channel picked yet, the Chain shows the master's.
    const valid = s.channel !== null && (s.channel === MASTER || !!s.session?.tracks.some((t) => t.id === s.channel));
    if (valid) s.setChainOpen(true);
    else s.selectChannel(MASTER, true);
  };

  const toggles: { id: keyof typeof PANELS; on: boolean; run: () => void; keys?: string; disabled?: boolean; note?: string }[] = [
    { id: "browser", on: browserOpen, run: () => useBrowser.getState().toggle(), keys: "Ctrl+Alt+B" },
    { id: "timeline", on: true, run: () => undefined, disabled: true, note: "always shown" },
    { id: "mixer", on: mixerOpen, run: () => useSession.getState().toggleMixer(), keys: "F9", disabled: !session },
    { id: "chain", on: chainOpen, run: toggleChain, disabled: !session },
  ];
  const shown = toggles.filter((t) => t.on && t.id !== "timeline").map((t) => PANELS[t.id].title);

  return (
    <div className="tg pnwrap" ref={ref}>
      <ToolButton
        className="hb"
        on={open}
        icon="panels"
        aria-label="Panels"
        aria-haspopup="menu"
        aria-expanded={open}
        data-tip={`Panels${shown.length ? ` · ${shown.join(", ")} shown` : ""}`}
        onClick={() => setOpen(!open)}
      >
        <span className="car">▾</span>
      </ToolButton>
      {open && (
        <Menu className="pnmenu">
          <MenuLabel>Show panels</MenuLabel>
          {toggles.map((t) => (
            <MenuItem
              key={t.id}
              label={
                <>
                  {PANELS[t.id].title}
                  {t.note && <span className="pnnote"> · {t.note}</span>}
                </>
              }
              checked={t.on}
              keys={t.keys}
              disabled={t.disabled}
              keep
              run={t.run}
            />
          ))}
          <MenuSep />
          <MenuLabel>Layout</MenuLabel>
          {(Object.keys(PRESETS) as PresetName[]).map((k) => (
            <MenuItem
              key={k}
              label={PRESETS[k].label}
              checked={preset === k}
              radio
              close={close}
              run={() => useLayout.getState().applyPreset(k)}
            />
          ))}
        </Menu>
      )}
    </div>
  );
}
