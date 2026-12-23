import { useState } from "react";
import type { Target } from "@/lib/api";
import { targetKey } from "@/lib/automation";
import { automate, removeAutomation, showAutomation } from "@/lib/automate";
import { channelLabels, clipsFor, controlInfo, targetChannel, targetName, targetsOf } from "@/lib/controls";
import { chanLabel } from "@/lib/mixer";
import type { MenuAt } from "@/lib/popup";
import { openControlMenu, useControlMenu } from "@/stores/control-menu";
import { useSession } from "@/stores/session-store";
import { MenuItem, MenuLabel, MenuSep, PopMenu } from "@/ui/Menu";

const close = () => openControlMenu(null);

/** The menus of `stores/control-menu`: a control's automation, and the
 * picker of a control. Rendered once, over everything. */
export function ControlMenu() {
  const menu = useControlMenu((s) => s.menu);
  if (!menu) return null;
  return menu.kind === "control" ? (
    <AutomationMenu key={targetKey(menu.target)} target={menu.target} at={menu.at} />
  ) : (
    <TargetMenu title={menu.title} channel={menu.channel} at={menu.at} pick={menu.pick} />
  );
}

/** Right-click on a control. */
function AutomationMenu({ target, at }: { target: Target; at: MenuAt }) {
  const session = useSession((s) => s.session);
  const overrides = useSession((s) => s.overrides);
  const range = useSession((s) => !!s.range);
  if (!session || !controlInfo(session, target)) return null;
  const key = targetKey(target);
  const clips = clipsFor(session, target);
  const held = clips.length > 0 && overrides.some((o) => targetKey(o.target) === key);
  return (
    <PopMenu at={at} title={`${chanLabel(session, targetChannel(session, target) ?? 0)} · ${targetName(session, target)}`} onClose={close}>
      <MenuItem
        label="Automate"
        hint={range ? "Makes a clip of automation over the ruler's range" : "Makes a clip of automation from the start to the end of the project"}
        run={() => void automate(target)}
        close={close}
      />
      {clips.length > 0 && (
        <>
          <MenuSep />
          <MenuItem label="Show automation" run={() => showAutomation(target)} close={close} />
          {held && (
            <MenuItem
              label="Back to automation"
              hint="It was turned by hand: this lets its curve move it again"
              run={() => void useSession.getState().release(target)}
              close={close}
            />
          )}
          <MenuItem
            label="Remove automation"
            hint={clips.length > 1 ? `Deletes its ${clips.length} clips` : "Deletes its clip"}
            run={() => removeAutomation(target)}
            close={close}
          />
        </>
      )}
    </PopMenu>
  );
}

/** Picks a control: a channel, then one of its own controls or a device,
 * then the device's control. Each step replaces the last, with a way back. */
function TargetMenu({ title, channel: first, at, pick }: { title: string; channel: number | null; at: MenuAt; pick: (t: Target) => void }) {
  const session = useSession((s) => s.session);
  const [channel, setChannel] = useState(first);
  const [device, setDevice] = useState<number | null>(null);
  if (!session) return null;
  const known = channel !== null && (channel === 0 || session.tracks.some((t) => t.id === channel));
  const targets = known ? targetsOf(session, channel) : null;
  const dev = targets?.devices.find((d) => d.id === device);
  const choose = (t: Target) => {
    close();
    pick(t);
  };
  const more = (label: React.ReactNode, key: string | number, run: () => void) => <MenuItem key={key} label={label} keys="›" keep run={run} />;
  return (
    // A new step is measured and placed anew.
    <PopMenu key={`${channel}.${device}`} at={at} title={title} className="tall" onClose={close}>
      {!targets && channelLabels(session).map((c) => more(<ChannelName number={c.number} name={c.name} />, c.id, () => setChannel(c.id)))}
      {targets && !dev && (
        <>
          <MenuItem label={`‹ ${chanLabel(session, channel!)}`} hint="Pick another channel" keep run={() => setChannel(null)} />
          <MenuSep />
          {targets.own.map((c) => (
            <MenuItem key={targetKey(c.target)} label={c.name} run={() => choose(c.target)} />
          ))}
          {targets.devices.length > 0 && <MenuLabel>Devices</MenuLabel>}
          {targets.devices.map((d) => more(d.name, d.id, () => setDevice(d.id)))}
        </>
      )}
      {dev && (
        <>
          <MenuItem label={`‹ ${chanLabel(session, channel!)} · ${dev.name}`} hint="Back to the channel" keep run={() => setDevice(null)} />
          <MenuSep />
          {dev.controls.map((c) => (
            <MenuItem key={targetKey(c.target)} label={c.name} run={() => choose(c.target)} />
          ))}
        </>
      )}
    </PopMenu>
  );
}

function ChannelName({ number, name }: { number: number; name: string }) {
  return (
    <>
      <span className="mno mono">C{number}</span>
      {name}
    </>
  );
}
