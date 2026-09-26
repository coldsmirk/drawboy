// View state that outlives the component showing it. The transcript is virtualized: a message
// scrolled out of reach unmounts, and mounts afresh on the way back — so the reader's choices
// inside it (a tool card opened, a long code block expanded, a diagram's source on view) live in
// a store the transcript owns, addressed by where they sit (message, part, markdown block,
// fence), and a remounted component reads back what it last held. Outside a transcript the hook
// is plain component state.

import type { Dispatch, ReactNode, SetStateAction } from "react";

import { createContext, use, useCallback, useEffect, useMemo, useState } from "react";

interface Scope {
  store: Map<string, unknown>;
  path: string;
}

const ViewStateContext = createContext<Scope | null>(null);
ViewStateContext.displayName = "ViewStateContext";

/**
 * A fresh store: the view state of everything below lives here, and dies with it.
 */
export function ViewStateRoot({ children }: { children: ReactNode }) {
  const [root] = useState<Scope>(() => {
    return { store: new Map(), path: "" };
  });

  return <ViewStateContext value={root}>{children}</ViewStateContext>;
}

/**
 * One level of the address: the slots below nest under `id`, so instances of a component in
 * different places never share one.
 */
export function ViewStateScope({ id, children }: { id: string; children: ReactNode }) {
  const parent = use(ViewStateContext);
  const scope = useMemo(() => parent && { store: parent.store, path: `${parent.path}/${id}` }, [parent, id]);

  return <ViewStateContext value={scope}>{children}</ViewStateContext>;
}

interface Held<T> {
  value: T;
  initial: T;
}

/**
 * `useState` for a view choice, kept across the transcript's virtualization: inside a
 * transcript the value is stored under `slot` at the component's place, so a component
 * scrolled away and back reads its last value. It starts at `initial` and returns to it
 * whenever `initial` changes — a default that follows a transition (a streaming message
 * settling folds its reasoning) — and otherwise holds the reader's choice. `initial` is
 * compared by identity.
 */
export function useViewState<T>(slot: string, initial: T): [T, Dispatch<SetStateAction<T>>] {
  const scope = use(ViewStateContext);
  const store = scope?.store;
  const key = scope ? `${scope.path}/${slot}` : null;
  const [held, setHeld] = useState<Held<T>>(() => {
    const kept = key === null ? undefined : store?.get(key) as Held<T> | undefined;

    return kept !== undefined && Object.is(kept.initial, initial) ? kept : { value: initial, initial };
  });
  const stale = !Object.is(held.initial, initial);

  // The default moved: it applies again (React's "adjust state when a prop changes" — the
  // render restarts with it, so a committed render always holds the current default).
  if (stale) {
    setHeld({ value: initial, initial });
  }

  useEffect(() => {
    if (key !== null) {
      store?.set(key, held);
    }
  }, [store, key, held]);

  const update = useCallback((action: SetStateAction<T>) => {
    setHeld(previous => {
      return {
        value: typeof action === "function" ? (action as (value: T) => T)(previous.value) : action,
        initial: previous.initial
      };
    });
  }, []);

  return [stale ? initial : held.value, update];
}
