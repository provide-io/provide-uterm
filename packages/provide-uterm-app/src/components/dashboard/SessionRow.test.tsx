//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { SessionRow } from "./SessionRow";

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

const restartMock = vi.fn();

beforeEach(() => {
  useDashboardStore.setState({ restart: restartMock } as never);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("SessionRow", () => {
  it("renders display name", () => {
    render(<SessionRow session={makeSession()} bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Dev Session")).toBeInTheDocument();
  });

  it("shows Live badge when connected", () => {
    render(<SessionRow session={makeSession({ connected: true })} bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("Live")).toBeInTheDocument();
  });

  it("shows Stopped badge when disconnected with no error", () => {
    render(
      <SessionRow
        session={makeSession({ connected: false, lastError: null })}
        bootstrap={BOOTSTRAP}
      />,
    );
    expect(screen.getByText("Stopped")).toBeInTheDocument();
    expect(screen.queryByText("Shared input")).toBeNull();
  });

  it("shows Error badge when lastError is set", () => {
    render(
      <SessionRow
        session={makeSession({ connected: false, lastError: "timeout" })}
        bootstrap={BOOTSTRAP}
      />,
    );
    expect(screen.getByText("Error")).toBeInTheDocument();
  });

  it("shows connector type badge", () => {
    render(<SessionRow session={makeSession({ connectorType: "ssh" })} bootstrap={BOOTSTRAP} />);
    expect(screen.getByText("ssh")).toBeInTheDocument();
  });

  it("shows rec badge when recording is enabled", () => {
    render(
      <SessionRow session={makeSession({ recordingEnabled: true })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.getByText("Recording")).toBeInTheDocument();
  });

  it("does not show rec badge when recording is disabled", () => {
    render(
      <SessionRow session={makeSession({ recordingEnabled: false })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.queryByText("Recording")).toBeNull();
  });

  it("shows visibility badge for non-public sessions", () => {
    render(
      <SessionRow session={makeSession({ visibility: "private" })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.getByText("private")).toBeInTheDocument();
  });

  it("does not show visibility badge for public sessions", () => {
    render(
      <SessionRow session={makeSession({ visibility: "public" })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.queryByText("public")).toBeNull();
  });

  it("shows Shared input for open input", () => {
    render(
      <SessionRow session={makeSession({ inputMode: "open" })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.getByText(/Shared input/)).toBeInTheDocument();
  });

  it("shows One person types at a time for hijack input", () => {
    render(
      <SessionRow session={makeSession({ inputMode: "hijack" })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.getByText(/One person types at a time/)).toBeInTheDocument();
  });

  it("shows error text in meta when lastError is set", () => {
    render(
      <SessionRow
        session={makeSession({ lastError: "connection reset" })}
        bootstrap={BOOTSTRAP}
      />,
    );
    expect(screen.getByText(/connection reset/)).toBeInTheDocument();
  });

  it("renders Manage link with correct href", () => {
    render(<SessionRow session={makeSession()} bootstrap={BOOTSTRAP} />);
    const link = screen.getByText("Manage");
    expect(link).toHaveAttribute("href", "/app/operator/s1");
  });

  it("renders Open link when connected", () => {
    render(
      <SessionRow session={makeSession({ connected: true })} bootstrap={BOOTSTRAP} />,
    );
    const link = screen.getByText("Open");
    expect(link).toHaveAttribute("href", "/app/session/s1");
  });

  it("does not render Open link when disconnected", () => {
    render(
      <SessionRow session={makeSession({ connected: false })} bootstrap={BOOTSTRAP} />,
    );
    expect(screen.queryByText("Open")).toBeNull();
  });

  it("renders Replay link when recording is available", () => {
    render(
      <SessionRow
        session={makeSession({ recordingAvailable: true })}
        bootstrap={BOOTSTRAP}
      />,
    );
    const link = screen.getByText("Replay");
    expect(link).toHaveAttribute("href", "/app/replay/s1");
  });

  it("does not render Replay link when recording is not available", () => {
    render(
      <SessionRow
        session={makeSession({ recordingAvailable: false })}
        bootstrap={BOOTSTRAP}
      />,
    );
    expect(screen.queryByText("Replay")).toBeNull();
  });

  it("restarts only after explicit confirmation", () => {
    render(<SessionRow session={makeSession()} bootstrap={BOOTSTRAP} />);
    fireEvent.click(screen.getByText("Restart"));
    expect(restartMock).not.toHaveBeenCalled();
    const cancel = screen.getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();
    expect(cancel).toHaveAccessibleDescription(/This interrupts the session/);
    fireEvent.keyDown(cancel, { key: "Escape" });
    expect(screen.getByRole("button", { name: "Restart Dev Session" })).toHaveFocus();
    fireEvent.click(screen.getByText("Restart"));
    fireEvent.click(screen.getByText("Cancel"));
    fireEvent.click(screen.getByText("Restart"));
    fireEvent.click(screen.getByText("Confirm restart"));
    expect(restartMock).toHaveBeenCalledWith("s1");
  });

  it("encodes session id in action hrefs", () => {
    render(
      <SessionRow
        session={makeSession({ sessionId: "has spaces" })}
        bootstrap={BOOTSTRAP}
      />,
    );
    const link = screen.getByText("Manage");
    expect(link).toHaveAttribute("href", "/app/operator/has%20spaces");
  });
});
