//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AppBootstrap, HttpRequestEntry } from "../../api/types";
import { useInspectStore } from "../../stores/inspectStore";

const sendJson = vi.hoisted(() => vi.fn());
vi.mock("./useInspectWs", () => ({ useInspectWs: () => ({ sendJson }) }));
import { InspectPage } from "./InspectPage";

const bootstrap: AppBootstrap = {
  page_kind: "inspect", title: "Inspect", app_path: "/app", assets_path: "/assets", session_id: "session-1",
};
const request = (id: string, method: string, url: string, intercepted = false): HttpRequestEntry => ({
  type: "http_req", id, ts: 1, method, url, headers: {}, body_size: 0, intercepted,
});

beforeEach(() => {
  sendJson.mockReset().mockReturnValue(true);
  useInspectStore.getState().clear();
  useInspectStore.getState().addRequest(request("one", "GET", "https://example.test/users"));
  useInspectStore.getState().addRequest(request("two", "POST", "https://example.test/upload", true));
});

describe("InspectPage", () => {
  it("requires a session id", () => {
    expect(() => render(<InspectPage bootstrap={{ ...bootstrap, session_id: undefined }} />)).toThrow(
      "inspect bootstrap missing session_id",
    );
  });

  it("filters exchanges, selects details, and resolves an intercepted action", () => {
    render(<InspectPage bootstrap={bootstrap} />);
    expect(screen.getByText("2 requests")).toBeInTheDocument();
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "POST" } });
    fireEvent.change(screen.getByPlaceholderText("Filter URL..."), { target: { value: "UPLOAD" } });
    expect(screen.getByText("1 request")).toBeInTheDocument();
    fireEvent.click(screen.getByText("https://example.test/upload"));
    fireEvent.click(screen.getByRole("button", { name: "Forward" }));
    expect(sendJson).toHaveBeenCalledWith({ type: "http_action", id: "two", action: "forward" });
    expect(useInspectStore.getState().exchanges[1]).toMatchObject({ interceptResolved: true, interceptAction: "forward" });
  });

  it("keeps the paused request and edits until an explicit retry succeeds", () => {
    sendJson.mockReturnValueOnce(false);
    useInspectStore.getState().addRequest({
      ...request("draft", "POST", "https://example.test/upload", true), headers: { "X-Review": "initial" },
    });
    useInspectStore.getState().select("draft");
    render(<InspectPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name: "Modify & Forward" }));
    fireEvent.change(screen.getByLabelText("Header 1 value"), { target: { value: "checked" } });
    fireEvent.change(screen.getByLabelText("Request body"), { target: { value: "revised" } });
    const send = screen.getByRole("button", { name: "Send Modified" });
    fireEvent.click(send);

    expect(screen.getByRole("alert")).toHaveTextContent("not sent");
    expect(screen.getByLabelText("Header 1 value")).toHaveValue("checked");
    expect(screen.getByLabelText("Request body")).toHaveValue("revised");
    expect(useInspectStore.getState().exchanges[2]?.interceptResolved).toBe(false);
    act(() => useInspectStore.getState().setWsStatus("connected"));
    expect(sendJson).toHaveBeenCalledOnce();

    fireEvent.click(send);
    expect(sendJson).toHaveBeenLastCalledWith({
      type: "http_action", id: "draft", action: "modify", headers: { "X-Review": "checked" }, body_b64: btoa("revised"),
    });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByLabelText("Request body")).toBeNull();
    expect(useInspectStore.getState().exchanges[2]?.interceptResolved).toBe(true);
  });

  it.each(["Forward", "Drop"])("keeps an unsent %s action pending", (name) => {
    sendJson.mockReturnValue(false);
    useInspectStore.getState().select("two");
    render(<InspectPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name }));
    expect(screen.getByRole("alert")).toHaveTextContent("not sent");
    expect(useInspectStore.getState().exchanges[1]).toMatchObject({ interceptResolved: false, interceptAction: null });
  });

  it.each(["Inspect: ON", "Intercept: OFF"])("leaves %s unchanged on send failure", (name) => {
    sendJson.mockReturnValue(false);
    render(<InspectPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name }));
    expect(screen.getByRole("alert")).toHaveTextContent("not sent");
    expect(sendJson).toHaveBeenCalledOnce();
    expect(useInspectStore.getState()).toMatchObject({ inspectEnabled: true, interceptEnabled: false });
  });

  it("reports a failure to send the second toggle independently", () => {
    sendJson.mockReturnValueOnce(true).mockReturnValueOnce(false);
    useInspectStore.setState({ inspectEnabled: true, interceptEnabled: true });
    render(<InspectPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name: "Inspect: ON" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/intercept/i);
    expect(useInspectStore.getState()).toMatchObject({ inspectEnabled: false, interceptEnabled: true });
  });

  it("turns interception off whenever inspection is disabled", () => {
    useInspectStore.setState({ inspectEnabled: true, interceptEnabled: true });
    render(<InspectPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name: "Inspect: ON" }));
    expect(useInspectStore.getState()).toMatchObject({ inspectEnabled: false, interceptEnabled: false });
    expect(sendJson).toHaveBeenNthCalledWith(1, { type: "http_inspect_toggle", enabled: false });
    expect(sendJson).toHaveBeenNthCalledWith(2, { type: "http_intercept_toggle", enabled: false });
  });

  it("enables interception independently while inspection remains active", () => {
    render(<InspectPage bootstrap={bootstrap} />);
    fireEvent.click(screen.getByRole("button", { name: "Intercept: OFF" }));
    expect(useInspectStore.getState().interceptEnabled).toBe(true);
    expect(sendJson).toHaveBeenCalledWith({ type: "http_intercept_toggle", enabled: true });
  });

  it("clears captured exchanges on unmount", () => {
    const view = render(<InspectPage bootstrap={bootstrap} />);
    view.unmount();
    expect(useInspectStore.getState().exchanges).toEqual([]);
  });
});
