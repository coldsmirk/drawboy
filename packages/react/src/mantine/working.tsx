// What the turn is doing now, told by a light that passes over the words.

import type { ReactNode } from "react";

export function Working({ children }: { children: ReactNode }) {
  return <span className="drawboy-working drawboy-truncate">{children}</span>;
}
