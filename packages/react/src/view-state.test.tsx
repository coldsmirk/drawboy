import type { ReactNode } from "react";

import { fireEvent, render, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { useViewState, ViewStateRoot, ViewStateScope } from "./view-state";

function Toggle({ slot = "open", initial = false }: { slot?: string; initial?: boolean }) {
  const [open, setOpen] = useViewState(slot, initial);

  return (
    <button aria-pressed={open} type="button" onClick={() => setOpen(current => !current)}>
      {slot}
    </button>
  );
}

function Transcript({ children }: { children?: ReactNode }) {
  return <ViewStateRoot>{children}</ViewStateRoot>;
}

describe("useViewState", () => {
  it("is component state outside a transcript", () => {
    const { rerender } = render(<Toggle />);

    fireEvent.click(screen.getByRole("button"));
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "true");

    rerender(<span />);
    rerender(<Toggle />);
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "false");
  });

  it("keeps a choice across unmounting inside a transcript", () => {
    const { rerender } = render(<Transcript><Toggle /></Transcript>);

    fireEvent.click(screen.getByRole("button"));

    rerender(<Transcript />);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();

    rerender(<Transcript><Toggle /></Transcript>);
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "true");
  });

  it("tells places apart", () => {
    const both = (
      <Transcript>
        <ViewStateScope id="a"><Toggle slot="a" /></ViewStateScope>
        <ViewStateScope id="b"><Toggle slot="a" /></ViewStateScope>
      </Transcript>
    );
    const { rerender } = render(both);

    fireEvent.click(screen.getAllByRole("button")[0]!);

    rerender(<Transcript />);
    rerender(both);

    const [first, second] = screen.getAllByRole("button");

    expect(first).toHaveAttribute("aria-pressed", "true");
    expect(second).toHaveAttribute("aria-pressed", "false");
  });

  it("returns to its default when the default moves, mounted or not", () => {
    // Open while live, folded once settled — unless the reader chose otherwise since.
    const { rerender } = render(<Transcript><Toggle initial /></Transcript>);

    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "true");

    rerender(<Transcript><Toggle initial={false} /></Transcript>);
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(screen.getByRole("button"));
    rerender(<Transcript><Toggle initial={false} /></Transcript>);
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "true");

    // The default moved while the component was away: it applies on the way back.
    rerender(<Transcript />);
    rerender(<Transcript><Toggle initial /></Transcript>);
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "true");

    rerender(<Transcript />);
    rerender(<Transcript><Toggle initial={false} /></Transcript>);
    expect(screen.getByRole("button")).toHaveAttribute("aria-pressed", "false");
  });
});
