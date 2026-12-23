/** The arc knob's geometry, and turning one that is on screen without
 * React: what `Knob` draws and what an automated knob's frame loop moves. */

/** The angle, in degrees, of travel `f`: 0 to 1, or -1 to 1 when `bipolar`. */
function angle(f: number, bipolar: boolean): number {
  const v = Math.min(Math.max(f, bipolar ? -1 : 0), 1);
  return bipolar ? v * 135 : -135 + v * 270;
}

export interface KnobShape {
  track: string;
  arc: string;
  x1: string;
  y1: string;
  x2: string;
  y2: string;
}

export function knobShape(f: number, bipolar: boolean, size: number): KnobShape {
  const r = size * 0.38;
  const c = size / 2;
  const P = (deg: number, k = 1) => {
    const a = (deg * Math.PI) / 180;
    return [(c + r * k * Math.sin(a)).toFixed(2), (c - r * k * Math.cos(a)).toFixed(2)];
  };
  const arc = (a0: number, a1: number) => {
    const p0 = P(a0);
    const p1 = P(a1);
    return `M${p0[0]} ${p0[1]}A${r} ${r} 0 ${Math.abs(a1 - a0) > 180 ? 1 : 0} ${a1 > a0 ? 1 : 0} ${p1[0]} ${p1[1]}`;
  };
  const a = angle(f, bipolar);
  const a0 = bipolar ? 0 : -135;
  const [x1, y1] = P(a, 0.2);
  const [x2, y2] = P(a, 1);
  return {
    track: arc(-135, 135),
    // Too short an arc draws as a dot, so at rest there is none.
    arc: Math.abs(a - a0) > 0.5 ? arc(Math.min(a0, a), Math.max(a0, a)) : "",
    x1,
    y1,
    x2,
    y2,
  };
}

/** Turns the knob `svg` (as `Knob` drew it) to `f`. */
export function turnKnob(svg: SVGSVGElement | null, f: number, bipolar = false) {
  if (!svg) return;
  const s = knobShape(f, bipolar, Number(svg.getAttribute("width")));
  const arc = svg.children[1];
  const line = svg.children[2];
  arc.setAttribute("d", s.arc);
  line.setAttribute("x1", s.x1);
  line.setAttribute("y1", s.y1);
  line.setAttribute("x2", s.x2);
  line.setAttribute("y2", s.y2);
}

/** Changes an element's text only when it differs. */
export function setText(el: Element | null, text: string) {
  if (el && el.textContent !== text) el.textContent = text;
}
