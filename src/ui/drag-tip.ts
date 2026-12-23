/** A small readout beside what is being dragged. One at a time, on the
 * body, moved by the drag itself. */

let tip: HTMLDivElement | null = null;

/** Shows `text` up and to the right of the window point (x, y), kept inside
 * the window. */
export function showDragTip(x: number, y: number, text: string) {
  if (!tip) {
    tip = document.createElement("div");
    tip.className = "dragtip";
    document.body.appendChild(tip);
  }
  if (tip.textContent !== text) tip.textContent = text;
  const { width, height } = tip.getBoundingClientRect();
  const left = x + 12 + width > window.innerWidth - 4 ? x - 12 - width : x + 12;
  tip.style.transform = `translate(${Math.round(left)}px, ${Math.round(Math.max(4, y - 10 - height))}px)`;
}

export function hideDragTip() {
  tip?.remove();
  tip = null;
}
