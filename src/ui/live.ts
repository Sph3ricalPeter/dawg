import type { MouseEvent, ReactNode } from "react";

/** What an automated control hands the component that draws it: see
 * `lib/use-automation.tsx`. */
export interface Live {
  /** The `ref` of the control's outer element, which must be positioned. */
  attach: (el: HTMLElement | null) => void;
  onContextMenu: (e: MouseEvent) => void;
  /** The automation mark, or nothing. */
  mark: ReactNode;
  /** The control's value now, where its curve has it. */
  read: () => number;
  /** `text`, or while automated what turning it does. */
  hint: (text: string) => string;
}
