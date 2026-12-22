import { EqBody } from "./EqBody";
import type { DeviceDef } from "./types";

export const eq: DeviceDef<"eq"> = {
  kind: "eq",
  name: "EQ",
  hint: "Shape the tone: up to 12 bells, shelves and cuts",
  defaults: { bands: [] },
  active: (d) => d.bands.some((b) => b.on),
  Body: EqBody,
};
