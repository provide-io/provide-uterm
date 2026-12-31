//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { layoutPrefix } from "../../../../provide-uterm-frontend/src/workspace-handoff";
import type { AppBootstrap, SessionSummary } from "../../api/types";
import { useDashboardStore } from "../../stores/dashboardStore";
import { DashboardPage } from "./DashboardPage";
import { readWorkspaces, saveWorkspace, workspaceKey } from "./workspaceMemory";

const bootstrap: AppBootstrap = {
  app_path: "/lab", assets_path: "/static", page_kind: "dashboard", title: "uTerm",
};
const key = workspaceKey(bootstrap);
const monitor: SessionSummary = {
  sessionId: "monitor", displayName: "Machine 7", connectorType: "ssh", lifecycleState: "running",
  inputMode: "open", connected: true, autoStart: false, tags: [], recordingEnabled: false,
  recordingAvailable: false, owner: "operator", visibility: "private", lastError: null,
};
const log = { ...monitor, displayName: "Activity", sessionId: "logs" };
const layout = {
  version: 1,
  layout: {
    dir: "col", ratio: 0.5,
    first: { pane: "terminal", slot: 1, label: "Private label" },
    second: { pane: "terminal", slot: 2, label: "" },
  },
};
const workspace = { name: "Operations", ids: ["logs", "monitor"] };
const restore = () => screen.getByRole("button", { name: "Restore Operations" });
function select() {
  render(<DashboardPage bootstrap={bootstrap} />);
  fireEvent.click(screen.getByRole("button", { name: "Build a workspace" }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Activity/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Machine 7/ }));
  fireEvent.change(screen.getByLabelText("Workspace name"), { target: { value: " Operations " } });
}

beforeEach(() => {
  localStorage.clear();
  useDashboardStore.setState({ sessions: [monitor, log], refresh: vi.fn(), loading: false, error: null, filter: "" });
});
afterEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("saved workspaces", () => {
  it("lets people distinguish identical terminal names before selecting a source", () => {
    useDashboardStore.setState({ sessions: [monitor, { ...log, displayName: monitor.displayName }] });
    render(<DashboardPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name: "Build a workspace" }));
    expect(screen.queryByText("logs")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show session IDs" }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Machine 7.*logs/ }));
    expect(screen.getByRole("checkbox", { name: /Machine 7.*monitor/ })).not.toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Hide session IDs" }));
    expect(screen.queryByText("logs")).toBeNull();
    expect(screen.getByRole("checkbox", { checked: true })).toHaveAccessibleName(/Machine 7/);
  });

  it("persists only explicitly named, ordered source IDs with an optional layout reference", () => {
    localStorage.setItem(`${layoutPrefix}Stack`, JSON.stringify(layout));
    select();
    expect(localStorage.getItem(key)).toBeNull();
    fireEvent.change(screen.getByLabelText("Arrangement"), { target: { value: "Stack" } });
    expect(localStorage.getItem(key)).toBeNull();
    fireEvent.click(screen.getByText("Save workspace"));
    expect(JSON.parse(localStorage.getItem(key) ?? "null")).toEqual([{ ...workspace, layout: "Stack" }]);
    expect(restore()).toBeEnabled();
    expect(screen.getByRole("heading", { name: "Saved workspaces" })).toHaveFocus();
    expect(screen.getByRole("button", { name: "Build a workspace" })).toHaveAttribute("aria-expanded", "false");
    localStorage.removeItem(`${layoutPrefix}Stack`);
    fireEvent(window, new StorageEvent("storage", { key: `${layoutPrefix}Stack` }));
    expect(screen.getByText(/missing or incompatible/)).toBeVisible();
    expect(readWorkspaces({ ...bootstrap, app_path: "/other" })).toEqual([]);
    expect(() => saveWorkspace(bootstrap, workspace)).toThrow("already has that name");
  });

  it("lists the current display names, blocks missing sources and allows removing a shortcut", () => {
    saveWorkspace(bootstrap, workspace);
    useDashboardStore.setState({ sessions: [{ ...log, displayName: "Renamed" }] });
    render(<DashboardPage bootstrap={bootstrap} />);
    expect(screen.getByText("T1 · Renamed")).toBeVisible();
    expect(screen.getByText(/T2 · Unavailable/)).toBeVisible();
    expect(restore()).toBeDisabled();
    fireEvent.click(screen.getByText("Forget"));
    const cancel = screen.getByText("Cancel");
    expect(cancel).toHaveFocus();
    fireEvent.keyDown(cancel, { key: "Escape" });
    expect(screen.getByText("Forget")).toHaveFocus();
    fireEvent.click(screen.getByText("Forget"));
    fireEvent.click(screen.getByText("Confirm removal"));
    expect(localStorage.getItem(key)).toBeNull();
    expect(screen.queryByText("Operations")).toBeNull();
  });

  it("still supports removal when every session is inaccessible", () => {
    saveWorkspace(bootstrap, workspace);
    useDashboardStore.setState({ sessions: [] });
    render(<DashboardPage bootstrap={bootstrap} />);
    expect(restore()).toBeDisabled();
    expect(screen.getByText("Forget")).toBeEnabled();
    expect(screen.queryByText(/monitor|logs/)).toBeNull();
  });

  it("rechecks availability at launch and never substitutes another terminal", async () => {
    saveWorkspace(bootstrap, workspace);
    const refresh = vi.fn().mockResolvedValueOnce(undefined).mockImplementationOnce(async () => {
      useDashboardStore.setState({ sessions: [monitor, { ...log, connected: false }] });
    });
    useDashboardStore.setState({ refresh });
    render(<DashboardPage bootstrap={bootstrap} />);
    fireEvent.click(restore());
    expect(await screen.findByRole("alert")).toHaveTextContent("no longer available");
    expect(screen.getByText(/not a live terminal/)).toBeVisible();
    expect(restore()).toBeDisabled();
    expect(refresh).toHaveBeenCalledTimes(2);
  });

  it("offers an explicit fallback for a deleted or incompatible layout", () => {
    saveWorkspace(bootstrap, { ...workspace, layout: "Absent" });
    render(<DashboardPage bootstrap={bootstrap} />);
    expect(screen.getByText(/missing or incompatible/)).toBeVisible();
    expect(screen.getByRole("button", { name: "Open without layout Operations" })).toBeEnabled();
  });

  it("survives denied storage while keeping unsaved navigation available", () => {
    select();
    vi.spyOn(Object.getPrototypeOf(localStorage), "setItem").mockImplementation(() => { throw new Error(); });
    fireEvent.click(screen.getByText("Save workspace"));
    expect(screen.getByRole("alert")).toHaveTextContent("Browser storage is unavailable");
    expect(screen.getByRole("link", { name: "Open in Panels" }))
      .toHaveAttribute("href", "/static/panels.html?term=logs,monitor&fill=terminal");
  });

  it("drops untrusted IDs, malformed data, duplicates and unrelated fields", () => {
    localStorage.setItem(key, "invalid");
    expect(readWorkspaces(bootstrap)).toEqual([]);
    localStorage.setItem(key, JSON.stringify([
      { name: "Bad", ids: ["ok", "x~role"] }, { name: "Objects", ids: ["ok", {}] },
      { name: "Single", ids: ["ok"] }, { name: "Bad layout", ids: ["a", "b"], layout: "\n" },
      { ...workspace, extra: "discard" }, workspace, null,
    ]));
    expect(readWorkspaces(bootstrap)).toEqual([workspace]);
  });
});
