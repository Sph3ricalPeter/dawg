import { api, type ControlTable } from "./api";

let table: ControlTable | null = null;

/** Fetches the engine's table of controls, once, before the app is shown.
 * Without it (a plain browser) nothing can be automated and knobs use their
 * own ranges. Apart from `lib/controls`, which loads the stores: those read
 * the saved settings as they load, so they come after. */
export async function loadControls(): Promise<void> {
  table = await api.controlTable().catch(() => null);
}

export function controlTable(): ControlTable | null {
  return table;
}
