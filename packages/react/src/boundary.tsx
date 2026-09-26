// Render isolation: a subtree that throws — a host renderer tripping over a payload it did not
// expect, a renderer bug on odd model output — degrades to its fallback instead of unmounting
// the panel and the host application around it.

import type { ReactNode } from "react";

import { Component } from "react";

interface RenderBoundaryProps {
  fallback: ReactNode;
  /**
   * The content the boundary guards: when it changes, the boundary renders it afresh.
   */
  resetKey: unknown;
  children: ReactNode;
}

interface RenderBoundaryState {
  failed: boolean;
  resetKey: unknown;
}

export class RenderBoundary extends Component<RenderBoundaryProps, RenderBoundaryState> {
  static getDerivedStateFromError(): Partial<RenderBoundaryState> {
    return { failed: true };
  }

  static getDerivedStateFromProps(
    props: RenderBoundaryProps,
    state: RenderBoundaryState
  ): Partial<RenderBoundaryState> | null {
    return Object.is(props.resetKey, state.resetKey) ? null : { failed: false, resetKey: props.resetKey };
  }

  override state: RenderBoundaryState = { failed: false, resetKey: this.props.resetKey };

  override render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}
