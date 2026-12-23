/** What a control's automation menu does. */

import type { SessionState, Target } from "./api";
import { travelOf } from "./automation";
import { clipsFor, controlInfo, targetChannel } from "./controls";
import { valueShown } from "./live-controls";
import { beatFrames, BEATS_PER_BAR } from "./grid";
import { smoothScroll } from "./smooth-view";
import { allAutos, allClips, useSession } from "@/stores/session-store";

const store = useSession.getState;
/** How long a clip Automate makes when there is no audio to match, bars. */
const EMPTY_BARS = 4;

/** Where "Automate" puts a clip for `target` with no ruler range: over the
 * audio on the control's own track, from its first clip to its last. A
 * channel with no clips of its own (a bus, the master, an empty track) gets
 * the span of all the audio, and an empty project 4 bars. */
function audioSpan(s: SessionState, target: Target): [number, number] {
  const channel = targetChannel(s, target);
  const all = allClips(s);
  const own = all.filter(({ track }) => track.id === channel);
  const clips = (own.length ? own : all).map(({ clip }) => clip);
  if (!clips.length) return [0, Math.round(EMPTY_BARS * BEATS_PER_BAR * beatFrames(s.rate, s.bpm))];
  return [Math.min(...clips.map((c) => c.start)), Math.max(...clips.map((c) => c.start + c.len))];
}

/** Selects an automation clip and scrolls the timeline to it, unfolding its
 * track's lanes if they're folded away. */
function reveal(id: number) {
  const st = store();
  const found = st.session && allAutos(st.session).find((c) => c.clip.id === id);
  if (!found) return;
  if (found.lane.under != null) st.foldLanes(found.lane.under, false);
  st.setSelected([id]);
  const { view, width } = st;
  const { start, length } = found.clip;
  const from = (start - view.start) / view.fpp;
  const to = from + length / view.fpp;
  // Enough of it in view to see already: time stays put.
  if (Math.min(to, width) - Math.max(from, 0) < Math.min(40, length / view.fpp)) smoothScroll(from - width * 0.1);
  // Its lane may be new: once it has rendered.
  requestAnimationFrame(() =>
    document.querySelector(`[data-autolane="${found.lane.id}"]`)?.closest(".trow")?.scrollIntoView({ block: "nearest" }),
  );
}

/** Makes a clip and selects it. */
async function add(cmd: { target: Target; start: number; length: number; lane?: number; points?: { at: number; value: number }[] }) {
  const before = new Set(store().session ? allAutos(store().session!).map((c) => c.clip.id) : []);
  if (!(await store().apply({ type: "add_automation", ...cmd }))) return;
  const made = allAutos(store().session!).find((c) => !before.has(c.clip.id));
  if (made) reveal(made.clip.id);
}

/** "Automate": a clip for `target` over the ruler's range, else over its
 * track's audio (see `audioSpan`), flat where the control is now. */
export async function automate(target: Target) {
  const { session: s, range } = store();
  const info = s && controlInfo(s, target);
  if (!s || !info) return;
  const [start, end] = range ? [Math.round(range.a), Math.round(range.b)] : audioSpan(s, target);
  // One nothing automates yet starts at its own value, which the engine
  // knows exactly.
  const v = travelOf(info, valueShown(target));
  const points = clipsFor(s, target).length ? [0, end - start].map((at) => ({ at, value: v })) : undefined;
  await add({ target, start, length: end - start, points });
}

/** A new clip on a lane, at `at`: a bar long, or as far as the next clip. */
export async function automateAt(target: Target, lane: number, at: number) {
  const s = store().session;
  const row = s?.automationLanes.find((l) => l.id === lane);
  if (!s || !row) return;
  const bar = Math.round(BEATS_PER_BAR * beatFrames(s.rate, s.bpm));
  // At the zoom it's made at, wide enough to edit.
  const want = Math.max(bar, Math.round(120 * store().view.fpp));
  const next = Math.min(...row.clips.map((c) => c.start).filter((x) => x > at));
  const room = next - at;
  await add({ target, lane, start: at, length: room >= 64 ? Math.min(want, room) : want });
}

/** "Show automation": the clip nearest the playhead. */
export function showAutomation(target: Target) {
  const { session: s, playhead } = store();
  if (!s) return;
  const away = (c: { start: number; length: number }) => Math.max(0, c.start - playhead, playhead - c.start - c.length);
  const clips = clipsFor(s, target).sort((a, b) => away(a.clip) - away(b.clip));
  if (clips.length) reveal(clips[0].clip.id);
}

/** "Remove automation": every clip of the control, as one step. */
export function removeAutomation(target: Target) {
  const s = store().session;
  if (!s) return;
  const commands = clipsFor(s, target).map(({ clip }) => ({ type: "delete_automation" as const, clip: clip.id }));
  if (commands.length) void store().apply({ type: "batch", commands, label: "Remove automation" });
}
