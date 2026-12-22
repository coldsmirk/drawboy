// What a waiting card is about, and that it waits.

import type { ToolPart } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import { ToolIcon } from "../tool-words";

export function CardHead({
  call,
  state,
  children
}: { call: ToolPart; state: string; children: ReactNode }) {
  return (
    <div className="drawboy-card-head">
      <span className="drawboy-card-icon"><ToolIcon call={call} /></span>
      <span className="drawboy-card-title">{children}</span>
      <span className="drawboy-card-state">{state}</span>
    </div>
  );
}
