import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Browser } from "@/components/Browser";
import { browserKey } from "@/lib/browser-keys";
import { ClipPanel } from "@/components/ClipPanel";
import { ControlMenu } from "@/components/ControlMenu";
import { Dialogs } from "@/components/Dialogs";
import { TooltipLayer } from "@/components/Tooltip";
import { Dock } from "@/components/Dock";
import { panelHost, type PanelState } from "@/lib/dock";
import { Editor, TimelineHead } from "@/components/Editor";
import { ChainPanel } from "@/components/ChainPanel";
import { MixerPanel } from "@/components/MixerPanel";
import { ExportDialog } from "@/components/ExportDialog";
import { RecoverDialog } from "@/components/RecoverDialog";
import { TitleBar } from "@/components/TitleBar";
import { api, MASTER, type RecentProject } from "@/lib/api";
import {
  addFilesDialog,
  closeFrontTab,
  cycleTab,
  exportDialog,
  isAudio,
  isProject,
  newProject,
  openFileDialog,
  openPath,
  openProjectDialog,
  openRecent,
  requestClose,
  saveOrExport,
  saveProjectAs,
} from "@/lib/actions";
import { followAgent, useAgent } from "@/lib/agent";
import { getAppInfo, type AppInfo } from "@/lib/app-info";
import { dropTarget, refuseDrop, setDropHover } from "@/lib/drop";
import { DropGhost } from "@/components/DropGhost";
import { fmtFormat } from "@/lib/format";
import { everyFrameAtMost } from "@/lib/frame-loop";
import { isFloating, type PanelId } from "@/lib/layout";
import { useBrowser } from "@/stores/browser-store";
import { useLayout } from "@/stores/layout-store";
import { findAuto, frontName, useSession } from "@/stores/session-store";
import { CHECK_INTERVAL_MS, DEV_CHECK_INTERVAL_MS, useUpdaterStore } from "@/stores/updater-store";

export function EmptyState({ dropping }: { dropping: boolean }) {
  // An empty project takes the files it is given; with nothing open, one
  // file opens as a scratch session.
  const project = useSession((s) => !!s.session && !s.session.scratch);
  const [recent, setRecent] = useState<RecentProject[]>([]);
  useEffect(() => {
    if (!isTauri() || project) return;
    void api
      .recentProjects()
      .then((r) => setRecent(r.filter((p) => p.exists).slice(0, 5)))
      .catch(() => undefined);
  }, [project]);
  return (
    <div className={`empty${dropping ? " dropping" : ""}`}>
      <svg width="44" height="44" viewBox="0 0 24 24" fill="none" stroke="var(--text-faint)" strokeWidth="1.4">
        <path d="M12 3v12m0 0-4-4m4 4 4-4M4 17v3h16v-3" />
      </svg>
      <h3>Drop WAV or MP3 files here</h3>
      {project ? (
        <p>Each file gets its own track, all starting at the same point so they layer.</p>
      ) : (
        <p>One file opens on its own track so you can trim it, shape its volume and export it over the original. Drop several and each gets a track; Export mixes them down to one file.</p>
      )}
      <div className="row">
        <button className="btn" onClick={() => void (project ? addFilesDialog() : openFileDialog())}>
          Open files… <kbd>{project ? "Ctrl+Shift+O" : "Ctrl+O"}</kbd>
        </button>
        <button className="btn ghost" onClick={() => void openProjectDialog()}>
          Open project…
        </button>
      </div>
      {recent.length > 0 && (
        <div className="recent">
          <span className="faint">Recent projects</span>
          {recent.map((r) => (
            <button key={r.path} className="link" data-tip={r.path} onClick={() => void openRecent(r.path)}>
              {r.name}
            </button>
          ))}
        </div>
      )}
      <p className="faint tip">
        Tip: right-click any WAV or MP3 in Explorer and choose <b>Edit in dawg</b> (under “Show more options” on Windows 11).
      </p>
    </div>
  );
}

export function StatusBar({ hint }: { hint: string }) {
  const session = useSession((s) => s.session);
  const busy = useSession((s) => s.busy);
  const fallback = session
    ? `Drag the ruler to move the playhead, Ctrl+drag it for a range · drag clips to move them · click a clip's line for envelope points · drop files to add tracks · ${session.scratch ? "Ctrl+S exports, Ctrl+Shift+S saves a project" : "Ctrl+S saves, Ctrl+R exports"}`
    : "Drop WAV or MP3 files anywhere, or press Ctrl+O";
  return (
    <footer className="status">
      <span className="hint">{busy ?? (hint || fallback)}</span>
      {session && (
        <span className="r">
          <AiChip />
          <span>
            {session.simple ? `${fmtFormat(session.format, session.kbps)} (from file)` : `Mixdown at ${session.rate / 1000} kHz`}
          </span>
        </span>
      )}
    </footer>
  );
}

/** The coproducer chip: whether an agent has reached this window over MCP,
 * pulsing while it works. */
function AiChip() {
  const last = useAgent((s) => s.last);
  const busy = useAgent((s) => s.busy);
  const text = busy && last ? `AI working · ${last.tool.replace(/_/g, " ")}` : last ? "MCP · agent connected" : "MCP · no agent yet";
  return (
    <button
      className={`aichip${busy ? " busy" : ""}${last ? "" : " off"}`}
      data-hint="An AI agent works in this window through dawg-cli mcp: add it as an MCP server in Claude Code or Claude Desktop"
      onClick={() => {
        const toast = useSession.getState().showToast;
        if (last?.error) {
          toast(`The agent's last call (${last.tool}) failed: ${last.error}`);
          return;
        }
        void api
          .cliPath()
          .catch(() => null)
          .then((path) => {
            const cmd = `claude mcp add dawg -- ${path ? `"${path}"` : "dawg-cli"} mcp`;
            toast(`Connect an agent with: ${cmd}. Its edits land here as AI steps you can undo.`, {
              action: { label: "Copy", run: () => void navigator.clipboard.writeText(cmd).catch(() => undefined) },
            });
          });
      }}
    >
      <span className="d" />
      <span>{text}</span>
    </button>
  );
}

function Toast() {
  const toast = useSession((s) => s.toast);
  const hide = useSession((s) => s.hideToast);
  if (!toast) return null;
  return (
    <div className={`toast show${toast.error ? " error" : ""}`} role="status">
      <span>{toast.text}</span>
      {toast.action && (
        <button
          className="btn"
          onClick={() => {
            hide();
            toast.action!.run();
          }}
        >
          {toast.action.label}
        </button>
      )}
      <button className="tb x" aria-label="Dismiss" onClick={hide}>
        ✕
      </button>
    </div>
  );
}

function isTyping(e: KeyboardEvent): boolean {
  const t = e.target as HTMLElement | null;
  return !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable);
}

/** Del: the selected point of an automation curve, else the selected clips. */
function deleteSelection() {
  const s = useSession.getState();
  const point = s.autoPoint;
  const clip = point && s.session && findAuto(s.session, point.clip)?.clip;
  if (!clip || !s.envEdit) return void s.deleteClips(s.selected);
  if (clip.points.length < 2) return s.showToast("A curve keeps at least one point: delete the clip instead");
  void s.apply({ type: "set_automation", clip: clip.id, points: clip.points.filter((_, i) => i !== point.index) });
}

/** Keyboard shortcuts from the UX spec that apply to a scratch session. */
function useShortcuts() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const s = useSession.getState();
      if (s.dialog || s.exportOpen || isTyping(e)) return;
      const ctrl = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();
      let handled = true;
      if (ctrl && e.key === "Tab") cycleTab(e.shiftKey ? -1 : 1);
      else if (ctrl && (e.key === "PageDown" || e.key === "PageUp")) cycleTab(e.key === "PageUp" ? -1 : 1);
      else if (ctrl && !e.shiftKey && !e.altKey && /^[1-9]$/.test(e.key)) {
        // Ctrl+1..8 the tab at that place, Ctrl+9 the last, as browsers do.
        const t = e.key === "9" ? s.tabs.at(-1) : s.tabs[Number(e.key) - 1];
        if (t) void s.switchTab(t.id);
      } else if (ctrl && e.altKey && k === "b") useBrowser.getState().toggle();
      else if (ctrl && e.shiftKey && k === "o") void addFilesDialog();
      else if (ctrl && e.shiftKey && k === "t") void s.addTrack();
      else if (ctrl && e.shiftKey && k === "s") void saveProjectAs();
      else if (ctrl && k === "o") void openFileDialog();
      else if (ctrl && k === "n") newProject();
      else if (ctrl && k === "s") saveOrExport();
      else if (ctrl && k === "r") void exportDialog();
      else if (ctrl && (k === "y" || (e.shiftKey && k === "z"))) void s.redo();
      else if (ctrl && k === "z") void s.undo();
      else if (ctrl && k === "t") void s.cropToRange();
      else if (ctrl && k === "b") void s.duplicateSelected();
      else if (ctrl && k === "e") void s.splitAtPlayhead();
      else if (ctrl && k === "a") s.selectAll();
      else if (ctrl && k === "h" && s.session) s.toggleHistory();
      else if (!ctrl && e.key === "F9" && s.session) s.toggleMixer();
      else if (e.altKey && (e.key === "ArrowUp" || e.key === "ArrowDown") && s.session) {
        // Moves the track of the selected clip past the next lane.
        const tracks = s.session.tracks;
        const lanes = tracks.filter((t) => t.lane);
        const i = lanes.findIndex((t) => t.clips.some((c) => s.selected.includes(c.id)));
        const next = lanes[i + (e.key === "ArrowUp" ? -1 : 1)];
        if (i >= 0 && next) void s.apply({ type: "move_track", track: lanes[i].id, index: tracks.indexOf(next) });
      }
      else if (ctrl && k === "w") closeFrontTab();
      else if (ctrl && (k === "0" || k === "f")) s.fit();
      else if (ctrl && (k === "=" || k === "+")) s.zoomAt(s.width / 2, 0.5);
      else if (ctrl && k === "-") s.zoomAt(s.width / 2, 2);
      else if (!ctrl && e.key === " ") void s.togglePlay();
      else if (!ctrl && (e.key === "Delete" || e.key === "Backspace")) deleteSelection();
      else if (!ctrl && !e.altKey && (k === "f" || k === "l") && browserKey(k)) {
        // Over the Browser, F favourites the previewed file and L opens its labels.
      } else if (!ctrl && k === "e" && s.session) s.toggleEnvEdit();
      else if (!ctrl && k === "l" && s.session) s.toggleLoop();
      else if (!ctrl && e.key === "Home") {
        void s.stop();
        s.setPlayhead(0);
      } else if (!ctrl && e.key === "Escape") {
        const browser = useBrowser.getState();
        // A playing Browser preview stops first (unless Esc is closing a menu);
        // the next Esc clears the range and the selection, as in the mockup.
        if (browser.playing) {
          if (!document.querySelector(".menu")) browser.stop();
          e.preventDefault();
          return;
        }
        s.setRange(null);
        s.select(null);
      } else handled = false;
      if (handled) e.preventDefault();
    };
    // On Windows a lone Alt press and release opens the window's system menu,
    // which takes keyboard focus from the page, so the next Ctrl+wheel isn't
    // seen as Ctrl. Alt is a modifier here (snap bypass, Alt+wheel), never a
    // menu key, so its own presses are swallowed; Alt+F4 still closes.
    const onAlt = (e: KeyboardEvent) => {
      if (e.key === "Alt") e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("keydown", onAlt, true);
    window.addEventListener("keyup", onAlt, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keydown", onAlt, true);
      window.removeEventListener("keyup", onAlt, true);
    };
  }, []);
}

/** Follows the engine while playing: position and meter peaks, about 30
 * times a second. What's drawn runs on between polls (see Playhead). */
function usePlayheadPolling() {
  const playing = useSession((s) => s.playing);
  useEffect(() => {
    if (!playing) return;
    return everyFrameAtMost(30, () => useSession.getState().poll());
  }, [playing]);
}

/** Where a drop at window point (x, y) lands: onto a track at a time, or
 * onto new tracks. */
export type DropState = { files: number; track: string | null; refused: boolean } | null;

/** Dropped files open, or join the open session; the close button asks
 * about edits. */
function useWindowEvents(setDrop: (d: DropState) => void) {
  useEffect(() => {
    if (!isTauri()) return;
    const unlisten: Array<() => void> = [];
    let files = 0;
    let dragged: string[] = [];
    const at = (p: { x: number; y: number }) => {
      const dpr = window.devicePixelRatio || 1;
      return dropTarget(p.x / dpr, p.y / dpr);
    };
    const trackName = (id: number | null) => {
      if (id === null) return null;
      const t = useSession.getState().session?.tracks.find((t) => t.id === id);
      return t ? t.name || "the track" : null;
    };
    void getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        const hover = (pos: { x: number; y: number }) => {
          const dpr = window.devicePixelRatio || 1;
          setDropHover(dragged.length ? { paths: dragged, x: pos.x / dpr, y: pos.y / dpr } : null);
        };
        if (p.type === "enter") {
          dragged = p.paths.filter(isAudio);
          files = dragged.length;
          setDrop({ files, track: files === 1 ? trackName(at(p.position).track) : null, refused: at(p.position).refused });
          hover(p.position);
        } else if (p.type === "over") {
          setDrop({ files, track: files === 1 ? trackName(at(p.position).track) : null, refused: at(p.position).refused });
          hover(p.position);
        } else if (p.type === "leave") {
          setDrop(null);
          setDropHover(null);
        } else if (p.type === "drop") {
          setDrop(null);
          setDropHover(null);
          const project = p.paths.find(isProject);
          if (project) {
            openPath(project);
            return;
          }
          const audio = p.paths.filter(isAudio);
          const s = useSession.getState();
          if (!audio.length) {
            // Folders join the Browser.
            void useBrowser
              .getState()
              .addRoots(p.paths)
              .then((n) => {
                if (n) s.showToast(n === 1 ? "Added the folder to the Browser" : `Added ${n} folders to the Browser`);
                else if (p.paths.length) s.showToast("Only WAV and MP3 files, folders and dawg projects open here", { error: true });
              });
            return;
          }
          if (!s.session) {
            openPath(audio[0], audio.slice(1));
            return;
          }
          const t = at(p.position);
          if (t.refused) return refuseDrop();
          // One file goes where it's dropped; several get a track each.
          void s.importFiles(audio, { track: audio.length === 1 ? t.track : null, start: t.over ? t.start : 0 });
        }
      })
      .then((u) => unlisten.push(u));
    void getCurrentWindow()
      .onCloseRequested((e) => {
        // Either way through requestClose, which asks about unsaved edits
        // and clears the crash-recovery snapshot.
        e.preventDefault();
        void requestClose();
      })
      .then((u) => unlisten.push(u));
    return () => unlisten.forEach((u) => u());
  }, [setDrop]);
}

/** The window title follows the file, for the taskbar. */
function useWindowTitle(info: AppInfo | null) {
  const name = useSession(frontName);
  const dirty = useSession((s) => !!s.session?.dirty);
  useEffect(() => {
    const app = info?.channel === "dev" ? "dawg dev" : "dawg";
    const title = name ? `${dirty ? "• " : ""}${name} - ${app}` : app;
    document.title = title;
    if (isTauri()) void getCurrentWindow().setTitle(title).catch(() => undefined);
  }, [name, dirty, info]);
}

/** What each panel shows, for the dock. A docked Browser that's hidden
 * stays as its rail; a floating one goes away until it's shown again. */
function usePanels(): Record<PanelId, PanelState> {
  const scratch = useSession((s) => !!s.session?.scratch);
  const browserOpen = useBrowser((s) => (scratch ? s.openScratch : s.open));
  const browserFloats = useLayout((s) => isFloating(s.layout, "browser"));
  const chainShown = useSession(
    (s) => s.chainOpen && s.channel !== null && (s.channel === MASTER || !!s.session?.tracks.some((t) => t.id === s.channel)),
  );
  const mixerShown = useSession((s) => s.mixerOpen && !!s.session);
  return {
    browser: {
      shown: browserFloats ? browserOpen : true,
      collapsed: !browserOpen,
      close: { label: browserOpen ? "Hide" : "Show", run: () => useBrowser.getState().toggle() },
    },
    timeline: { shown: true },
    mixer: { shown: mixerShown, close: { label: "Close", run: () => useSession.getState().toggleMixer() } },
    chain: { shown: chainShown, close: { label: "Close", run: () => useSession.getState().setChainOpen(false) } },
  };
}

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [hint, setHint] = useState("");
  const [drop, setDrop] = useState<DropState>(null);
  const dropping = drop !== null;
  const session = useSession((s) => s.session);
  const panels = usePanels();

  useEffect(() => {
    let timer: number | undefined;
    void getAppInfo().then((info) => {
      setInfo(info);
      const updater = useUpdaterStore.getState();
      updater.init(info.updatesEnabled);
      if (!info.updatesEnabled) return;
      void updater.checkNow();
      // "dawg dev" gets a build on every push, so it looks more often.
      const every = info.channel === "dev" ? DEV_CHECK_INTERVAL_MS : CHECK_INTERVAL_MS;
      timer = window.setInterval(() => void useUpdaterStore.getState().checkNow(), every);
    });
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    if (!isTauri()) return;
    // "Edit in dawg" and Unity's external editor pass the file on the
    // command line. A later launch hands it to this window and says so.
    const take = () =>
      void api.startupFile().then((path) => {
        if (path) openPath(path, [], true);
      });
    take();
    const unlisten = listen("open-requested", take);
    return () => void unlisten.then((f) => f());
  }, []);

  useEffect(followAgent, []);

  useShortcuts();
  usePlayheadPolling();
  useWindowEvents(setDrop);
  useWindowTitle(info);

  const over = useRef<HTMLElement | null>(null);
  const onOver = (e: React.MouseEvent) => {
    over.current = (e.target as HTMLElement).closest<HTMLElement>("[data-hint]");
    setHint(over.current?.dataset.hint ?? "");
  };
  // Turning a control by hand changes what its hint says, under a mouse
  // that hasn't moved to another one.
  const overrides = useSession((s) => s.overrides.length);
  useEffect(() => {
    if (over.current?.isConnected) setHint(over.current.dataset.hint ?? "");
  }, [overrides]);

  return (
    <div className="app" onMouseOver={onOver} onContextMenu={(e) => e.preventDefault()}>
      <TitleBar info={info} />
      <Dock panels={panels} />
      {createPortal(<Browser />, panelHost("browser"))}
      {createPortal(
        <>
          <TimelineHead />
          <main className="arrangement">
            {session && (session.scratch || session.tracks.length > 0 || session.automationLanes.length > 0) ? <Editor /> : <EmptyState dropping={dropping} />}
            <DropGhost />
            {session && drop && (
              <div className="dropbar">
                {drop.refused
                  ? "Audio goes on a track, not on an automation lane"
                  : drop.track
                  ? `Drop to add it to ${drop.track} where you let go`
                  : drop.files > 1
                    ? `Drop to add ${drop.files} files, each on a new track`
                    : "Drop to add it on a new track"}
              </div>
            )}
          </main>
        </>,
        panelHost("timeline"),
      )}
      {createPortal(session ? <MixerPanel /> : null, panelHost("mixer"))}
      {createPortal(session ? <ChainPanel /> : null, panelHost("chain"))}
      <StatusBar hint={hint} />
      <ClipPanel />
      <ControlMenu />
      <Dialogs />
      <ExportDialog />
      <RecoverDialog />
      <Toast />
      <TooltipLayer />
    </div>
  );
}
