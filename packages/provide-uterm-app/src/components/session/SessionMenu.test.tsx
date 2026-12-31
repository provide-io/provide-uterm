//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useDashboardStore } from "../../stores/dashboardStore";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { SessionMenu } from "./SessionMenu";
import { panelsLink } from "./panelsLink";

const bootstrap: AppBootstrap = {
  app_path: "/ui", assets_path: "/ui/assets", page_kind: "session", title: "Terminal",
};
const summary: SessionSummary = {
  sessionId: "demo", displayName: "Demo", connectorType: "ssh", lifecycleState: "running",
  inputMode: "open", connected: true, autoStart: false, tags: [], recordingEnabled: true,
  recordingAvailable: true, owner: null, visibility: "private", lastError: null,
};

beforeEach(() => {
  useDashboardStore.setState({
    refresh: vi.fn(), loading: false, error: null,
    sessions: [summary, { ...summary, sessionId: "test/1", displayName: "Second" }],
  });
});

describe("session navigation", () => {
  it("fetches alternatives only when opened and returns focus on Escape", () => {
    render(<SessionMenu bootstrap={bootstrap} sessionId="demo" summary={summary} />);
    const button = screen.getByRole("button", { name: /Session options/ });
    expect(useDashboardStore.getState().refresh).not.toHaveBeenCalled();
    fireEvent.click(button);
    expect(useDashboardStore.getState().refresh).toHaveBeenCalledOnce();
    expect(screen.getByRole("link", { name: /Second/ })).toHaveAttribute("href", "/ui/session/test%2F1");
    expect(screen.getByRole("link", { name: "Open in Panels" }))
      .toHaveAttribute("href", "/ui/assets/panels.html?term=demo&fill=terminal");
    expect(screen.getByRole("link", { name: "Review recording" })).toHaveAttribute("href", "/ui/replay/demo");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(button).toHaveFocus();
    expect(button).toHaveAttribute("aria-expanded", "false");
  });

  it("keeps IDs available on demand without changing session links", () => {
    render(<SessionMenu bootstrap={bootstrap} sessionId="demo" summary={summary} />);
    const open = screen.getByRole("button", { name: /Session options/ });
    fireEvent.click(open);
    const details = screen.getByRole("button", { name: "Session IDs" });
    expect(details).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("demo")).toBeNull();
    expect(screen.queryByText("test/1")).toBeNull();
    fireEvent.click(details);
    expect(details).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("demo")).toBeVisible();
    expect(screen.getByText("test/1")).toBeVisible();
    expect(screen.getByRole("link", { name: /Second/ })).toHaveAttribute("href", "/ui/session/test%2F1");
    fireEvent.keyDown(details, { key: "Escape" });
    fireEvent.click(open);
    expect(details).toHaveAttribute("aria-expanded", "false");
  });

  it("avoids cross-origin assets and unsafe session selectors", () => {
    for (const assets_path of ["//other.example", "https://other.example", "/\\other.example"]) {
      expect(panelsLink({ ...bootstrap, assets_path }, "demo")).toBeUndefined();
    }
    expect(panelsLink(bootstrap, "test?invite")).toBeUndefined();
  });

  it("copies only the user URL and offers a manual fallback", async () => {
    const writeText = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("blocked"));
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    try {
      render(<SessionMenu bootstrap={{ ...bootstrap, page_kind: "operator" }} sessionId="test/1" summary={null} />);
      const button = screen.getByRole("button", { name: /Copy session link/ });
      fireEvent.click(button);
      const url = `${window.location.origin}/ui/session/test%2F1`;
      expect(writeText).toHaveBeenCalledWith(url);
      expect(await screen.findByText(/Copied/)).toBeVisible();
      fireEvent.click(button);
      expect(await screen.findByLabelText("Session link")).toHaveValue(url);
      fireEvent.pointerDown(document.body);
      expect(screen.getByRole("button", { name: /Session options/ })).toHaveAttribute("aria-expanded", "false");
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
