import type { SessionSummary } from "@coldsmirk/drawboy-core";

import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { SessionMenu } from "./session-menu";
import { fakeClient, renderWithAssistant } from "./testing";

function session(id: string, title: string | null, turnActive = false): SessionSummary {
  return {
    id,
    title,
    turn_active: turnActive,
    created_at: "2026-09-26T08:00:00Z",
    updated_at: "2026-09-26T08:00:00Z"
  };
}

function openMenu(): void {
  fireEvent.click(screen.getByRole("button", { name: "Conversations" }));
}

describe("SessionMenu", () => {
  it("pages through the conversations", async () => {
    const client = fakeClient();

    client.sessionPages.push(
      { sessions: [session("s1", "First")], next_cursor: "cursor-1" },
      { sessions: [session("s2", "Second"), session("s3", null)], next_cursor: null }
    );
    renderWithAssistant(<SessionMenu />, client);
    openMenu();

    expect(await screen.findByText("First")).toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Show more" }));
    expect(await screen.findByText("Second")).toBeInTheDocument();
    // An image alone gives a conversation no title.
    expect(screen.getByText("Untitled conversation")).toBeInTheDocument();
    expect(screen.getByText("First")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Show more" })).not.toBeInTheDocument();
  });

  it("tells a failed load from an empty list", async () => {
    const client = fakeClient();

    client.sessionPages.push(new Error("offline"), { sessions: [], next_cursor: null });
    renderWithAssistant(<SessionMenu />, client);
    openMenu();

    expect(await screen.findByText("The conversations could not be loaded.")).toBeInTheDocument();
    expect(screen.queryByText("No conversations yet")).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Try again" }));
    expect(await screen.findByText("No conversations yet")).toBeInTheDocument();
  });

  it("deletes only on a confirming second click, and never a conversation mid-reply", async () => {
    const client = fakeClient();

    client.sessionPages.push({ sessions: [session("s1", "First"), session("s2", "Busy", true)], next_cursor: null });
    renderWithAssistant(<SessionMenu />, client);
    openMenu();
    await screen.findByText("First");

    const [idle, busy] = await screen.findAllByRole("button", { name: "Delete conversation" });

    expect(busy).toBeDisabled();
    fireEvent.click(idle as HTMLElement);
    expect(client.deleted).toEqual([]);
    fireEvent.click(await screen.findByRole("button", { name: "Click again to delete" }));
    expect(client.deleted).toEqual(["s1"]);
  });

  it("leaves the open conversation as it is when it is picked again", async () => {
    const client = fakeClient({ sessionId: "s1", status: "streaming" });

    const page = { sessions: [session("s1", "Current"), session("s2", "Other")], next_cursor: null };

    client.sessionPages.push(page, page);
    renderWithAssistant(<SessionMenu />, client);
    openMenu();
    fireEvent.click(await screen.findByText("Current"));
    expect(client.opened).toEqual([]);

    openMenu();
    fireEvent.click(await screen.findByText("Other"));
    expect(client.opened).toEqual(["s2"]);
  });
});
