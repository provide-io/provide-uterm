//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppBootstrap, RecordingEntryView, SessionSummary } from "../api/types";
import { DashboardPage } from "../components/dashboard/DashboardPage";
import { SessionList } from "../components/dashboard/SessionList";
import { InspectList } from "../components/inspect/InspectList";
import { InspectPage } from "../components/inspect/InspectPage";
import { OperatorPage } from "../components/operator/OperatorPage";
import { ReplayPage } from "../components/replay/ReplayPage";
import { useDashboardStore } from "../stores/dashboardStore";
import { useInspectStore } from "../stores/inspectStore";
import { useReplayStore } from "../stores/replayStore";
import { useSessionStore } from "../stores/sessionStore";
import { useTerminalStore } from "../stores/terminalStore";

vi.mock("../components/widgets/HijackHost", () => ({
  HijackHost: ({ sessionId }: { sessionId: string }) => <div data-testid="hijack-host">{sessionId}</div>,
}));
vi.mock("../components/replay/TimelineCanvas", () => ({
  TimelineCanvas: () => <canvas data-testid="timeline" />,
}));
vi.mock("../components/inspect/useInspectWs", () => ({
  useInspectWs: () => ({ sendJson: vi.fn() }),
}));

const BASE: AppBootstrap = {
  page_kind: "dashboard",
  title: "Test",
  app_path: "/app",
  assets_path: "/assets",
  session_id: "s1",
};

const SESSION: SessionSummary = {
  sessionId: "s1",
  displayName: "Alpha",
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
};

beforeEach(() => {
  window.history.replaceState(null, "", "/app/");
  useDashboardStore.setState({
    sessions: [],
    filter: "",
    loading: false,
    error: null,
    refresh: vi.fn().mockResolvedValue(undefined),
  });
  useInspectStore.getState().clear();
  useReplayStore.setState({
    limit: 200,
    filter: "",
    entries: [],
    index: 0,
    loading: false,
    error: null,
    load: vi.fn().mockResolvedValue(undefined),
  });
  useSessionStore.setState({
    summary: null,
    loading: false,
    error: null,
    load: vi.fn().mockResolvedValue(undefined),
  });
  useTerminalStore.setState({ mounted: false, error: null, connectionStatus: "disconnected", cols: 0, rows: 0 });
});

afterEach(() => {
  window.history.replaceState(null, "", "/app/");
  vi.restoreAllMocks();
});

describe("URL state sync and actionable empty/error states", () => {
  it("DashboardPage initializes filter from ?q= and syncs changes via replaceState", () => {
    window.history.replaceState(null, "", "/app/?q=prod");
    useDashboardStore.setState({ sessions: [SESSION] });
    render(<DashboardPage bootstrap={BASE} />);

    expect(useDashboardStore.getState().filter).toBe("prod");

    fireEvent.change(screen.getByPlaceholderText("Filter sessions..."), { target: { value: "staging" } });
    expect(window.location.search).toBe("?q=staging");

    fireEvent.change(screen.getByPlaceholderText("Filter sessions..."), { target: { value: "" } });
    expect(window.location.search).toBe("");
  });

  it("DashboardPage Retry button retries refresh on error", () => {
    const refresh = vi.fn().mockResolvedValue(undefined);
    useDashboardStore.setState({ error: "Network failed", refresh });
    render(<DashboardPage bootstrap={BASE} />);

    refresh.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(refresh).toHaveBeenCalledOnce();
  });

  it("SessionList shows Clear filter when filtered and Quick connect link when empty", () => {
    useDashboardStore.setState({ sessions: [SESSION], filter: "nomatch" });
    const { rerender } = render(<SessionList bootstrap={BASE} filter="nomatch" />);

    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(useDashboardStore.getState().filter).toBe("");

    act(() => useDashboardStore.setState({ sessions: [] }));
    rerender(<SessionList bootstrap={BASE} filter="" />);
    const link = screen.getByRole("link", { name: /Quick connect/i });
    expect(link).toHaveAttribute("href", "/app/connect");
  });

  it("ReplayPage initializes from 1-indexed ?event= and syncs on navigation", () => {
    window.history.replaceState(null, "", "/app/replay/s1?event=2");
    const entries: RecordingEntryView[] = [
      { ts: 1, event: "read", payload: {}, screen: "one" },
      { ts: 2, event: "read", payload: {}, screen: "two" },
      { ts: 3, event: "read", payload: {}, screen: "three" },
    ];
    useReplayStore.setState({
      entries,
      index: 2,
      loading: false,
      error: null,
      load: vi.fn().mockResolvedValue(undefined),
    });

    render(<ReplayPage bootstrap={{ ...BASE, page_kind: "replay" }} />);
    expect(useReplayStore.getState().index).toBe(1);
    expect(window.location.search).toBe("?event=2");

    act(() => {
      useReplayStore.getState().next();
    });
    expect(window.location.search).toBe("?event=3");

    act(() => useReplayStore.setState({ playing: true, index: 0 }));
    expect(window.location.search).toBe("?event=3");
    act(() => useReplayStore.setState({ playing: false }));
    expect(window.location.search).toBe("?event=1");
    act(() => useReplayStore.setState({ limit: 25 }));
    expect(window.location.search).toBe("");
  });

  it("InspectPage initializes and syncs ?method= and ?q=, and InspectList shows capture hint", () => {
    window.history.replaceState(null, "", "/app/inspect/s1?method=POST&q=upload");
    render(<InspectPage bootstrap={{ ...BASE, page_kind: "inspect" }} />);

    expect(useInspectStore.getState().methodFilter).toBe("POST");
    expect(useInspectStore.getState().urlFilter).toBe("upload");

    fireEvent.change(screen.getByRole("combobox"), { target: { value: "GET" } });
    fireEvent.change(screen.getByPlaceholderText("Filter URL..."), { target: { value: "users" } });
    expect(window.location.search).toBe("?method=GET&q=users");

    render(<InspectList exchanges={[]} selected={null} onSelect={vi.fn()} />);
    expect(screen.getAllByText("Enable Inspect above to capture HTTP traffic.").length).toBeGreaterThan(0);
  });

  it("OperatorPage Retry button reloads session on error", () => {
    const load = vi.fn().mockResolvedValue(undefined);
    useSessionStore.setState({ error: "Failed to load session", load });
    render(<OperatorPage bootstrap={{ ...BASE, page_kind: "operator" }} />);

    load.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(load).toHaveBeenCalledWith("s1");
  });
});
