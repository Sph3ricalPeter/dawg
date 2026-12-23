import { type RefObject, useLayoutEffect, useState } from "react";
import { useSession } from "@/stores/session-store";

/** A lane's height in px as it's resized. Its width, the same for every
 * lane, goes to the store, which counts the zoom from it. */
export function useLaneSize(ref: RefObject<HTMLElement | null>): number {
  const [height, setHeight] = useState(96);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      useSession.getState().setWidth(el.clientWidth);
      setHeight(el.clientHeight);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return height;
}
