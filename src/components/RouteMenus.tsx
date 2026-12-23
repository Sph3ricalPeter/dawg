import { useRef } from "react";
import { type DeviceKind, type DeviceState } from "@/lib/api";
import { DEVICE_KINDS, deviceDef } from "@/devices";
import { commitDrag, removeSend, setDeviceOn, setSend } from "@/lib/chain-edit";
import { fmtDb, MIN_GAIN_DB } from "@/lib/format";
import { knobControl } from "@/lib/knob";
import {
  chanLabel,
  channelName,
  channelNumber,
  chainOf,
  MAX_DEVICES,
  mixerOrder,
  SEND_MAX_DB,
  sendFrac,
  wouldLoop,
} from "@/lib/mixer";
import type { MenuAt } from "@/lib/popup";
import { useSession, useTracks } from "@/stores/session-store";
import { valueShown } from "@/lib/live-controls";
import { useAutomation } from "@/lib/use-automation";
import { Knob } from "@/ui/Knob";
import { setText, turnKnob } from "@/ui/knob-shape";
import { KNOB } from "@/ui/tokens";
import { MenuItem, MenuNote, MenuSep, PopMenu } from "@/ui/Menu";
import { VOL_MIN } from "@/ui/Volume";

const store = useSession.getState;

/** A send level knob: −∞ at the bottom, 0 dB at 75%, +6 dB at the top;
 * `text` puts its level beside it. */
export function SendKnob({ from, to, db, size = KNOB.sm, text = false }: { from: number; to: number; db: number; size?: number; text?: boolean }) {
  const level = useRef<HTMLSpanElement>(null);
  const auto = useAutomation({ type: "send", from, to }, db, "Send level", (v, el) => {
    turnKnob(el.querySelector("svg"), sendFrac(v));
    setText(level.current, fmtDb(v));
  });
  const ctl = knobControl(
    () => Math.max(VOL_MIN, auto.read()),
    { rate: 0.25, min: VOL_MIN, max: SEND_MAX_DB, step: 1, res: 0.1, detent: 0.3 },
    (v, done) => {
      const gain = v <= VOL_MIN ? MIN_GAIN_DB : v;
      if (auto.hold(gain)) return;
      if (done) commitDrag();
      else setSend(from, to, gain, true);
    },
  );
  return (
    <>
      <span
        className="sendk"
        onPointerDown={ctl.onPointerDown}
        ref={(el) => {
          ctl.ref(el);
          auto.attach(el);
        }}
        onContextMenu={auto.onContextMenu}
        onDoubleClick={() => auto.hold(0) || setSend(from, to, 0, false)}
        data-hint={auto.hint(`Send level ${fmtDb(db)} · drag up or down (Shift fine) · double-click for 0 dB`)}
      >
        <Knob f={sendFrac(db)} size={size} color="var(--k-vol)" />
        {auto.mark}
      </span>
      {text && (
        <span className="sv mono" ref={level}>
          {fmtDb(db)}
        </span>
      )}
    </>
  );
}

/** Where a channel sends: a checklist of every other channel and the
 * master, each connected one with its level. Ticking keeps the menu open;
 * a channel that would make a loop can't be ticked. */
export function SendMenu({ from, at, onClose }: { from: number; at: MenuAt; onClose: () => void }) {
  const session = useSession((s) => s.session);
  const tracks = useTracks();
  if (!session) return null;
  const s = { ...session, tracks };
  const me = tracks.find((t) => t.id === from);
  if (!me) return null;
  return (
    <PopMenu at={at} onClose={onClose} title={`${chanLabel(s, from)} sends to`} className="sendmenu">
      {mixerOrder(tracks)
        .filter((id) => id !== from)
        .map((id) => {
          const snd = me.sends.find((x) => x.to === id);
          const loop = !snd && wouldLoop(s, from, id);
          return (
            <div className="srow" key={id}>
              <MenuItem
                close={onClose}
                keep
                checked={!!snd}
                disabled={loop}
                hint={loop ? `${channelName(s, id)} already feeds ${channelName(s, from)}, so this would loop` : undefined}
                label={
                  <>
                    <span className="mno mono">C{channelNumber(s, id)}</span>
                    {channelName(s, id)}
                    {loop && <span className="dim"> · would loop</span>}
                  </>
                }
                run={() => (snd ? removeSend(from, id) : setSend(from, id, 0, false))}
              />
              {snd && (
                <SendKnob from={from} to={id} db={snd.gainDb} text />
              )}
            </div>
          );
        })}
      {me.sends.length === 0 && <MenuNote warn>No output: this channel is silent</MenuNote>}
    </PopMenu>
  );
}

/** A device's "Input from": its own signal, or another channel's. */
export function SidechainMenu({ device, channel, at, onClose }: { device: DeviceState; channel: number; at: MenuAt; onClose: () => void }) {
  const session = useSession((s) => s.session);
  const tracks = useTracks();
  if (!session) return null;
  const s = { ...session, tracks };
  const set = (from: number | null) => void store().apply({ type: "set_sidechain", device: device.id, from });
  return (
    <PopMenu at={at} onClose={onClose} title="Sidechain: listen to" className="scmenu">
      <MenuItem close={onClose} checked={device.sidechain == null} label="Off (its own input)" run={() => set(null)} />
      <MenuSep />
      {tracks
        .filter((t) => t.id !== channel)
        .map((t) => {
          const loop = wouldLoop(s, t.id, channel);
          return (
            <MenuItem
              key={t.id}
              close={onClose}
              checked={device.sidechain === t.id}
              disabled={loop && device.sidechain !== t.id}
              hint={loop ? `${channelName(s, channel)} already feeds ${channelName(s, t.id)}, so this would loop` : undefined}
              label={
                <>
                  <span className="mno mono">C{channelNumber(s, t.id)}</span>
                  {channelName(s, t.id)}
                  {loop && <span className="dim"> · would loop</span>}
                </>
              }
              run={() => set(t.id)}
            />
          );
        })}
    </PopMenu>
  );
}

/** Adds a device to the end of a chain (or at `index`). */
export function AddDeviceMenu({ channel, index, at, onClose }: { channel: number; index?: number; at: MenuAt; onClose: () => void }) {
  const session = useSession((s) => s.session);
  if (!session) return null;
  const full = chainOf(session, channel).length >= MAX_DEVICES;
  const add = (kind: DeviceKind) =>
    void store().apply(index === undefined ? { type: "add_device", channel, kind } : { type: "add_device", channel, kind, index });
  return (
    <PopMenu at={at} onClose={onClose} title={`Add to ${channelName(session, channel)}`}>
      {DEVICE_KINDS.map((k) => (
        <MenuItem key={k} close={onClose} disabled={full} hint={deviceDef(k).hint} label={deviceDef(k).name} run={() => add(k)} />
      ))}
      {full && <MenuNote>A chain holds {MAX_DEVICES} devices</MenuNote>}
    </PopMenu>
  );
}

/** A device's ⋯ menu. */
export function DeviceMenu({ device, channel, at, onClose }: { device: DeviceState; channel: number; at: MenuAt; onClose: () => void }) {
  const session = useSession((s) => s.session);
  if (!session) return null;
  const chain = chainOf(session, channel);
  const i = chain.findIndex((d) => d.id === device.id);
  const on = !!valueShown({ type: "device_on", device: device.id });
  return (
    <PopMenu at={at} onClose={onClose} title={deviceDef(device.kind).name}>
      <MenuItem
        close={onClose}
        label={on ? "Bypass" : "Enable"}
        run={() => setDeviceOn(device.id, !on)}
      />
      <MenuItem
        close={onClose}
        label="Duplicate"
        disabled={chain.length >= MAX_DEVICES}
        run={() => void store().apply({ type: "copy_device", device: device.id, channel, index: i + 1 })}
      />
      <MenuSep />
      <MenuItem close={onClose} label="Delete" keys="Del" run={() => void store().apply({ type: "remove_device", device: device.id })} />
    </PopMenu>
  );
}
