//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppBootstrap, RecordingEntryView, SessionSummary } from "../api/types";
import { useReplayStore } from "../stores/replayStore";
import { useSessionStore } from "../stores/sessionStore";
import { useTerminalStore } from "../stores/terminalStore";

vi.mock("./widgets/HijackHost", () => ({
  HijackHost: ({ sessionId, surface }: { sessionId: string; surface?: string }) => (
    <div data-testid="hijack-host">{sessionId}:{surface ?? "user"}</div>
  ),
}));
vi.mock("./replay/TimelineCanvas", () => ({ TimelineCanvas: () => <canvas data-testid="timeline" /> }));

import { OperatorPage } from "./operator/OperatorPage";
import { ReplayPage } from "./replay/ReplayPage";
import { SessionPage } from "./session/SessionPage";

const summary: SessionSummary = {
  sessionId: "session-1", displayName: "Primary", connectorType: "ssh", lifecycleState: "running",
  inputMode: "open", connected: true, autoStart: false, tags: [], recordingEnabled: true,
  recordingAvailable: true, owner: null, visibility: "private", lastError: null,
};
const base: AppBootstrap = {
  page_kind: "session", title: "Terminal", app_path: "/app", assets_path: "/assets", session_id: "session-1",
};
const entry: RecordingEntryView = { ts: 1, event: "read", payload: { data: "hello" }, screen: "hello" };

beforeEach(() => {
  useSessionStore.setState({ summary, loading: false, error: null, load: vi.fn() });
  useTerminalStore.setState({ mounted: true, connectionStatus: "connected", cols: 120, rows: 40, error: null });
  useReplayStore.setState({ entries: [entry], index: 0, loading: false, error: null, load: vi.fn() });
});

describe("operational pages", () => {
  it("loads and renders a user session with connectivity metadata", () => {
    render(<SessionPage bootstrap={base} />);
    expect(useSessionStore.getState().load).toHaveBeenCalledWith("session-1");
    expect(screen.getByRole("main")).toHaveAttribute("id", "ut-main");
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Terminal · Primary");
    expect(screen.getByTestId("terminal-surface")).toContainElement(screen.getByTestId("hijack-host"));
    expect(screen.getByTestId("hijack-host")).toHaveTextContent("session-1:user");
    expect(screen.getByText("120×40")).toBeInTheDocument();
    expect(screen.getByText("Shared input")).toBeInTheDocument();
  });

  it("loads and renders the operator surface with recording state", () => {
    render(<OperatorPage bootstrap={{ ...base, page_kind: "operator" }} />);
    expect(useSessionStore.getState().load).toHaveBeenCalledWith("session-1");
    expect(screen.getByTestId("hijack-host")).toHaveTextContent("session-1:operator");
    expect(screen.getByText("recording")).toBeInTheDocument();
    expect(screen.getAllByText("Connected").length).toBeGreaterThan(0);
  });

  it("keeps the terminal mounted when toggling operator controls", () => {
    render(<OperatorPage bootstrap={{ ...base, page_kind: "operator" }} />);
    const terminal = screen.getByTestId("hijack-host");
    const controls = screen.getByRole("button", { name: "Controls" });
    expect(controls).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(controls);
    expect(controls).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(controls);
    expect(controls).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("hijack-host")).toBe(terminal);
  });

  it("distinguishes a mounted terminal from a connected session", () => {
    useTerminalStore.setState({ connectionStatus: "disconnected" });
    render(<SessionPage bootstrap={base} />);
    expect(screen.getByText("Disconnected")).toBeInTheDocument();
  });

  it("loads and renders replay details and event count", () => {
    render(<ReplayPage bootstrap={{ ...base, page_kind: "replay" }} />);
    expect(useReplayStore.getState().load).toHaveBeenCalledWith("session-1");
    expect(screen.getByRole("region", { name: "Screen snapshot" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Event details" })).toBeInTheDocument();
    expect(screen.getByText("1 event")).toBeInTheDocument();
    expect(screen.getAllByText("hello", { exact: false })).toHaveLength(2);
    expect(screen.getByTestId("timeline")).toBeInTheDocument();
  });

  it("rejects operational pages without a session id", () => {
    const invalid = { ...base, session_id: undefined };
    expect(() => render(<SessionPage bootstrap={invalid} />)).toThrow("session bootstrap missing session_id");
    expect(() => render(<OperatorPage bootstrap={{ ...invalid, page_kind: "operator" }} />)).toThrow(
      "operator bootstrap missing session_id",
    );
    expect(() => render(<ReplayPage bootstrap={{ ...invalid, page_kind: "replay" }} />)).toThrow(
      "replay bootstrap missing session_id",
    );
  });
});

describe("recording recovery", () => {
  it("offers a recovery path instead of disabled playback on an empty recording", () => {
    useReplayStore.setState({ entries: [], origin: null, filter: "" });
    render(<ReplayPage bootstrap={{ ...base, page_kind: "replay" }} />);
    expect(screen.queryByRole("button", { name: "Play" })).toBeNull();
    expect(screen.getByRole("link", { name: "Open session" })).toHaveAttribute("href", "/app/session/session-1");
    fireEvent.click(screen.getByText("Check again"));
    expect(useReplayStore.getState().load).toHaveBeenCalledTimes(2);
  });

  it("clears an empty event filter", () => {
    useReplayStore.setState({ entries: [], filter: "read" });
    render(<ReplayPage bootstrap={{ ...base, page_kind: "replay" }} />);
    fireEvent.click(screen.getByText("Show all events"));
    expect(useReplayStore.getState().filter).toEqual("");
  });

  it("allows retrying failed loads", () => {
    useReplayStore.setState({ entries: [], error: "Unavailable" });
    render(<ReplayPage bootstrap={{ ...base, page_kind: "replay" }} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Unavailable");
    fireEvent.click(screen.getByText("Retry"));
    expect(useReplayStore.getState().load).toHaveBeenCalledTimes(2);
  });
});
