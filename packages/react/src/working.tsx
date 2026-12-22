// What the turn is doing now, told by a light that passes over the words.

import type { ReactNode, Ref } from "react";

export function Working({ children, ref }: { children: ReactNode; ref?: Ref<HTMLSpanElement> }) {
  return <span ref={ref} className="drawboy-working drawboy-truncate">{children}</span>;
}
