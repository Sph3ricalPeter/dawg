/** The mark on an automated control: a dot at its corner, hollow while the
 * control is held by hand. Sits in the nearest positioned parent; a click
 * is the caller's (show the automation, or give the control back to it). */
export function AutoMark({ held, name, onClick }: { held: boolean; name: string; onClick: () => void }) {
  return (
    <button
      type="button"
      className={`amark${held ? " held" : ""}`}
      aria-label={held ? `Back to automation: ${name}` : `Show automation: ${name}`}
      data-hint={held ? `${name} is held by hand: click for Back to automation, which resumes the curve` : `${name} is automated · click to show its clip on the timeline`}
      onPointerDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
    />
  );
}
