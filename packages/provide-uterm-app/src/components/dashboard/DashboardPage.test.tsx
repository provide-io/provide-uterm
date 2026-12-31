//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as sessionsApi from "../../api/sessions";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { DashboardPage } from "./DashboardPage";

const BOOTSTRAP: AppBootstrap = {
  page_kind: "dashboard",
  title: "Test",
  app_path: "/app",
  assets_path: "/assets",
};

function makeSession(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    sessionId: "s1",
    displayName: "Dev Session",
    connectorType: "pty",
    lifecycleState: "running",
    inputMode: "open",
    connected: true,
    autoStart: false,
    tags: [],
    recordingEnabled: false,
    recordingAvailable: false,
    owner: null,
    visibility: "public",
    lastError: null,
    ...overrides,
  };
}

const refreshMock = vi.fn().mockResolvedValue(undefined);
const setFilterMock = vi.fn();

function resetStore(sessions: SessionSummary[] = [], error: string | null = null) {
  useDashboardStore.setState({
    sessions,
    filter: "",
    loading: false,
    error,
    refresh: refreshMock,
    setFilter: setFilterMock,
  } as never);
}

beforeEach(() => {
  resetStore();
});

afterEach(() => {
  vi.restoreAllMocks();
  resetStore();
});

describe("DashboardPage", () => {
  it("starts a demo only on request and recovers when the server refuses", async () => {
    const connect = vi.spyOn(sessionsApi, "quickConnect").mockRejectedValue(new Error("Access denied"));
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.queryByText("Errors")).toBeNull();
    expect(screen.getByText("Connect with SSH")).toHaveAttribute("href", "/app/connect?transport=ssh");
    expect(screen.getByRole("region", { name: "Open your first session" })).toHaveTextContent("Type /help");
    expect(connect).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText("Try ushell"));
    expect(connect).toHaveBeenCalledWith({ connector_type: "shell", display_name: "ushell" });
    expect(await screen.findByRole("alert")).toHaveTextContent("Access denied");
    expect(screen.getByText("Try ushell")).toBeEnabled();
  });

  it("returns focus to the filter after clearing a search with no matches", () => {
    resetStore([makeSession()]);
    useDashboardStore.setState({ filter: "unknown", setFilter: (filter) => useDashboardStore.setState({ filter }) });
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    const clear = screen.getByRole("button", { name: "Clear filter" });
    clear.focus();
    fireEvent.click(clear);
    expect(screen.getByRole("textbox")).toHaveFocus();
    expect(screen.getByRole("textbox")).toHaveValue("");
    expect(screen.getByText("Dev Session")).toBeVisible();
  });

  it("calls refresh on mount", async () => {
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    await waitFor(() => {
      expect(refreshMock).toHaveBeenCalled();
    });
  });

  it("renders the title", () => {
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Session overview")).toBeInTheDocument();
  });

  it("leads to the SSH keys only where they are good for something", () => {
    const { rerender } = render(<DashboardPage bootstrap={{ ...BOOTSTRAP, app_path: "/ui", ssh_keys: true }} />);
    expect(screen.getByRole("link", { name: "SSH keys" })).toHaveAttribute("href", "/ui/ssh-keys");
    rerender(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.queryByRole("link", { name: "SSH keys" })).toBeNull();
    expect(screen.getByRole("link", { name: "Quick connect" })).toBeInTheDocument();
  });

  it("renders Dashboard crumb via AppHeader", () => {
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Dashboard")).toBeInTheDocument();
  });

  it("renders Quick connect link", () => {
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    const link = screen.getByText("Quick connect");
    expect(link).toHaveAttribute("href", "/app/connect");
  });

  it("shows zero session errors without claiming global system health", () => {
    resetStore([makeSession()]);
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Errors").parentElement).toHaveTextContent("Errors0");
  });

  it("shows error count when sessions have errors", () => {
    resetStore([makeSession({ lastError: "timeout" })]);
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Errors").parentElement).toHaveTextContent("Errors1");
  });

  it("renders metric cards", () => {
    resetStore([
      makeSession({ sessionId: "s1", connected: true, lifecycleState: "running" }),
      makeSession({ sessionId: "s2", connected: false, lifecycleState: "stopped", recordingEnabled: true }),
    ]);
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getAllByText("Sessions").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Live").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Errors").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Recording").length).toBeGreaterThanOrEqual(1);
  });

  it("displays error banner when error is set", () => {
    resetStore([], "Something went wrong");
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Something went wrong")).toBeInTheDocument();
  });

  it("does not display error banner when no error", () => {
    resetStore([]);
    const { container } = render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(container.querySelector("[class*='error']")?.textContent).toBeFalsy();
  });

  it("shows Refresh button", () => {
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Refresh")).toBeInTheDocument();
  });

  it("shows Loading text when loading", () => {
    useDashboardStore.setState({
      sessions: [],
      filter: "",
      loading: true,
      error: null,
      refresh: refreshMock,
      setFilter: setFilterMock,
    } as never);
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Loading…")).toBeInTheDocument();
  });

  it("calls refresh when Refresh button is clicked", () => {
    refreshMock.mockClear();
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    fireEvent.click(screen.getByText("Refresh"));
    // Once on mount + once on click
    expect(refreshMock).toHaveBeenCalledTimes(2);
  });

  it("renders the filter input placeholder when sessions exist", () => {
    resetStore([makeSession()]);
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.getByPlaceholderText("Filter sessions...")).toBeInTheDocument();
  });
});

describe("workspace picker", () => {
  it("uses selection order, limits the workspace to four and resets removed sources", () => {
    const sessions = ["alpha", "beta", "gamma", "delta", "omega"].map((sessionId) =>
      makeSession({ sessionId, displayName: sessionId.toUpperCase() }));
    resetStore(sessions);
    const { rerender } = render(<DashboardPage bootstrap={BOOTSTRAP} />);
    const open = screen.getByRole("button", { name: "Build a workspace" });
    expect(open).toHaveAttribute("data-command", "Build a workspace");
    fireEvent.click(open);
    const check = (name: string) => screen.getByRole("checkbox", { name: new RegExp(name) });
    fireEvent.click(check("BETA"));
    expect(screen.getByRole("button", { name: "Open in Panels" })).toBeDisabled();
    fireEvent.click(check("ALPHA"));
    const href = () => screen.getByRole("link", { name: "Open in Panels" }).getAttribute("href");
    expect(href()).toBe("/assets/panels.html?term=beta,alpha&fill=terminal");
    fireEvent.click(check("GAMMA"));
    fireEvent.click(check("BETA"));
    fireEvent.click(check("BETA"));
    fireEvent.click(check("DELTA"));
    expect(check("OMEGA")).toBeDisabled();
    expect(screen.getByText("T4")).toBeInTheDocument();
    expect(href()).toBe("/assets/panels.html?term=alpha,gamma,beta,delta&fill=terminal&arrange=grid");
    fireEvent.click(screen.getByText("Clear selection"));
    expect(check("GAMMA")).not.toBeChecked();
    fireEvent.keyDown(check("GAMMA"), { key: "Escape" });
    expect(open).toHaveFocus();
    expect(open).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(open);
    fireEvent.click(check("ALPHA"));
    fireEvent.click(check("BETA"));
    rerender(<DashboardPage bootstrap={{ ...BOOTSTRAP, assets_path: "//elsewhere.test" }} />);
    expect(screen.queryByRole("link", { name: "Open in Panels" })).toBeNull();
  });

  it("requires multiple live, addressable terminal sources", () => {
    resetStore([
      makeSession(),
      makeSession({ sessionId: "bad~role" }),
      makeSession({ sessionId: "stopped", connected: false }),
      makeSession({ sessionId: "paused", lifecycleState: "paused" }),
      makeSession({ sessionId: "desktop", connectorType: "vnc" }),
    ]);
    render(<DashboardPage bootstrap={BOOTSTRAP} />);
    expect(screen.queryByRole("button", { name: "Build a workspace" })).toBeNull();
  });
});
