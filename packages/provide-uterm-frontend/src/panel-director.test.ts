//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Director } from "./panel-director.js";
import { PanelsPage } from "./panels.js";

// Exercise production markup, rendering, layout validation and event bindings.
// Simulate the network endpoints, canvas encoder and dialog methods absent in jsdom.
vi.mock("./vnc-page.js", () => ({
  attachVnc: (screen: HTMLElement, _params: unknown, callbacks: any) => {
    screen.append(document.createElement("canvas"));
    callbacks.onStatus("connected");
    return { disconnect: vi.fn() };
  },
}));
vi.mock("./terminal-element.js", () => ({ registerTerminalElement: vi.fn() }));
class Terminal extends HTMLElement {
  viewportText = vi.fn(() => "first");
  connect() {
    this.dispatchEvent(new CustomEvent("uterm:connection", { detail: { connected: true } }));
  }
}
customElements.define("uterm-terminal", Terminal);
const markup = readFileSync("panels.html", "utf8");
const el = <T extends HTMLElement = HTMLButtonElement>(selector: string) => document.querySelector<T>(selector)!;
const click = (selector: string) => el(selector).click();
const timeline = () => el<HTMLInputElement>("#timeline");
const terminal = () => el<Terminal>("uterm-terminal");
const dialog = () => el<HTMLDialogElement>("#presets");
const key = "uterm.layout.v1.";
function seek(index: number, selector = "#timeline") {
  const input = el<HTMLInputElement>(selector);
  input.value = String(index);
  input.dispatchEvent(new Event("input"));
}
function choose(name: string) {
  const saved = el<HTMLSelectElement>("#saved");
  saved.value = name;
  saved.dispatchEvent(new Event("change"));
}
function record() {
  click("#capture");
  terminal().viewportText.mockReturnValue("second");
  vi.advanceTimersByTime(500);
  terminal().viewportText.mockReturnValue("third");
  vi.advanceTimersByTime(500);
  click("#capture");
}
let page: PanelsPage;
let detach: () => void;
beforeEach(async () => {
  vi.useFakeTimers();
  localStorage.clear();
  document.body.innerHTML = new DOMParser().parseFromString(markup, "text/html").body.innerHTML;
  dialog().showModal = () => {
    dialog().open = true;
  };
  dialog().close = () => {
    dialog().open = false;
  };
  const stage = el("#panels-stage");
  page = new PanelsPage(stage, "?term=review~browser,queue,monitor&vnc=studio~private-lease~desktop");
  const events = vi.spyOn(document, "addEventListener");
  new Director(stage, el("#director"), page);
  const handler = events.mock.calls.find(([name]) => name === "keydown")![1];
  detach = () => document.removeEventListener("keydown", handler, true);
  events.mockRestore();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ drawImage: vi.fn() } as any);
  vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockReturnValue("data:image/jpeg;base64,AA==");
  vi.advanceTimersByTime(0);
  await Promise.resolve();
});
afterEach(() => {
  detach();
  el("#panels-stage").dispatchEvent(new Event("panels-reset"));
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  document.body.replaceChildren();
});

describe("sampling and replay", () => {
  it("captures the visible terminal and scales VNC while leaving its source unmodified", () => {
    const canvas = el<HTMLCanvasElement>(".pane-vnc canvas");
    canvas.width = 2560;
    canvas.height = 1440;
    expect(el("#stats").textContent).toBe("2/2 connected");
    record();
    expect(canvas.width).toBe(2560);
    const draw = canvas.getContext("2d")!.drawImage;
    expect(draw).toHaveBeenCalledWith(canvas, 0, 0, 960, 540);
    expect(canvas.toDataURL).toHaveBeenCalledWith("image/jpeg", 0.72);
    expect(timeline().max).toBe("2");
    expect(el("#stats").textContent).toContain("1.0s");
    expect(localStorage.length).toBe(0);
    click("#play");
    expect(el(".pane-term .review div").textContent).toBe("first");
    expect(el<HTMLImageElement>(".review img").src).toBe("data:image/jpeg;base64,AA==");
    expect(el(".pane-term .pane-screen").inert).toBe(true);
    vi.advanceTimersByTime(499);
    expect(timeline().value).toBe("0");
    vi.advanceTimersByTime(1);
    expect(el(".pane-term .review div").textContent).toBe("second");
    click("#play");
    vi.advanceTimersByTime(2000);
    expect(timeline().value).toBe("1");
    click("#play");
    vi.advanceTimersByTime(500);
    expect(el("#play").textContent).toBe("Play");
    expect(el(".pane-term .review div").textContent).toBe("third");
    click("#live");
    expect(el(".pane-term .pane-screen").inert).toBe(false);
    expect(el(".pane-term .review").hidden).toBe(true);
    expect(document.querySelector(".review img")).toBeNull();
    expect(el("#play").disabled).toBe(false);
  });
  it("allows independent seeking and live return, then resynchronizes the panes", () => {
    record();
    click("#play");
    seek(2, ".pane-term .review input");
    vi.advanceTimersByTime(1500);
    expect(el(".pane-term .review output").textContent).toBe("Replay 1.0s");
    expect(el(".pane-vnc .review output").textContent).toBe("Replay 0.0s");
    click(".pane-vnc .review button");
    expect(el(".pane-vnc .review").hidden).toBe(true);
    expect(el(".pane-term .review").hidden).toBe(false);
    seek(1);
    for (const pane of document.querySelectorAll<HTMLElement>(".review")) {
      expect(pane.hidden).toBe(false);
      expect(pane.querySelector("output")?.textContent).toBe("Replay 0.5s");
    }
    click(".pane-vnc .review button");
    click(".pane-term .review button");
    expect(el("#live").disabled).toBe(true);
  });
  it("ignores a delayed seek on an old replay after the layout changed", () => {
    record();
    seek(2);
    const stale = el<HTMLInputElement>(".pane-term .review input");
    page.nautilus();
    stale.dispatchEvent(new Event("input"));
    expect(el(".pane-term .review").hidden).toBe(true);
    expect(el(".pane-term .pane-screen").inert).toBe(false);
    expect(timeline().disabled).toBe(true);
  });
  it("never hides a live screen when its review controls are missing", () => {
    record();
    el(".pane-term .review output").remove();
    el(".pane-vnc .review").remove();
    seek(1);
    expect(el(".pane-term .pane-screen").inert).toBe(false);
    expect(el(".pane-term .review").hidden).toBe(true);
    expect(el("#live").disabled).toBe(true);
    click("#discard");
    expect(timeline().disabled).toBe(true);
  });
  it("keeps a single frame readable and clears sampled content when discarded", () => {
    terminal().viewportText.mockReturnValue("<strong>plain text</strong>");
    click("#capture");
    click("#capture");
    click("#play");
    expect(el(".pane-term .review div").textContent).toBe("<strong>plain text</strong>");
    expect(document.querySelector(".review strong")).toBeNull();
    expect(el("#play").textContent).toBe("Play");
    click("#discard");
    expect(el(".pane-term .review div").textContent).toBe("");
    expect(timeline().disabled).toBe(true);
    expect(el("#discard").disabled).toBe(true);
    expect(el("#play").disabled).toBe(true);
    expect(el("#stats").textContent).toBe("2/2 connected");
  });
  it("does not overwrite reviewed samples without confirmation", () => {
    record();
    const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
    seek(1);
    click("#capture");
    expect(timeline().max).toBe("2");
    expect(el(".pane-term .review div").textContent).toBe("second");
    click("#capture");
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(timeline().max).toBe("0");
    expect(el(".pane-term .review").hidden).toBe(true);
    expect(el("#play").disabled).toBe(true);
  });
  it("preserves gaps on disconnect and still lets the user stop recording", async () => {
    click("#capture");
    for (const pane of document.querySelectorAll<HTMLElement>(".pane")) pane.dataset.state = "disconnected";
    await Promise.resolve();
    expect(el("#capture").disabled).toBe(false);
    vi.advanceTimersByTime(500);
    click("#capture");
    expect(el("#capture").disabled).toBe(true);
    seek(1);
    expect(el(".pane-term .review div").textContent).toBe("No frame available");
    expect(el(".pane-vnc .review div").textContent).toBe("No frame available");
    expect(terminal().viewportText).toHaveBeenCalledOnce();
    terminal().connect();
    await Promise.resolve();
    expect(el("#capture").disabled).toBe(false);
  });
  it.each(["empty", "no-context", "read-error", "context-error"])("isolates a VNC capture failure (%s)", (mode) => {
    if (mode === "empty") el<HTMLCanvasElement>("canvas").width = 0;
    if (mode === "no-context") vi.mocked(HTMLCanvasElement.prototype.getContext).mockReturnValue(null);
    if (mode === "read-error")
      vi.mocked(HTMLCanvasElement.prototype.toDataURL).mockImplementation(() => {
        throw new Error("no frame");
      });
    if (mode === "context-error")
      vi.mocked(HTMLCanvasElement.prototype.getContext).mockImplementation(() => {
        throw new Error("detached canvas");
      });
    record();
    seek(1);
    expect(el(".pane-vnc .review div").textContent).toBe("No frame available");
    expect(el(".pane-term .review div").textContent).toBe("second");
  });
  it("keeps other panes recording when a terminal disappears between ticks", () => {
    terminal().viewportText.mockImplementationOnce(() => {
      throw new Error("view disposed");
    });
    record();
    seek(0);
    expect(el(".pane-term .review div").textContent).toBe("No frame available");
    expect(el(".review img")).toBeTruthy();
    seek(1);
    expect(el(".pane-term .review div").textContent).toBe("second");
  });
  it("limits duration and leaves captured frames playable", () => {
    click("#capture");
    vi.advanceTimersByTime(181000);
    expect(el("#capture").textContent).toBe("Record");
    expect(el("#play").disabled).toBe(false);
    expect(el("#stats").textContent).toContain("180.0s");
    expect(vi.getTimerCount()).toBe(0);
  });
  it("enforces the byte cap without keeping a partial final sample", () => {
    terminal().viewportText.mockReturnValue("x".repeat(1024 * 1024));
    click("#capture");
    vi.advanceTimersByTime(8000);
    expect(el("#capture").textContent).toBe("Record");
    expect(timeline().max).toBe("14");
    expect(el("#stats").textContent).toContain("30.0 MiB");
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("focus and layout changes", () => {
  it("tours in display order and restores keyboard access after the final pane", () => {
    const one = el(".pane-vnc"),
      two = el(".pane-term");
    click("#tour");
    expect(el(".spotlight")).toBe(one);
    expect(two.inert).toBe(true);
    expect(el(".pane-vnc .zoom").getAttribute("aria-pressed")).toBe("true");
    vi.advanceTimersByTime(3500);
    expect(el(".spotlight")).toBe(two);
    expect(one.inert).toBe(true);
    expect(two.inert).toBe(false);
    vi.advanceTimersByTime(3500);
    expect(document.querySelector(".spotlight")).toBeNull();
    expect(one.inert || two.inert).toBe(false);
    expect(el("#tour").textContent).toBe("Tour");
    expect(vi.getTimerCount()).toBe(0);
  });
  it("explicit focus and ending the tour both cancel automatic stepping", () => {
    click("#tour");
    click("#tour");
    expect(document.querySelector(".spotlight")).toBeNull();
    click("#tour");
    click(".pane-vnc .zoom");
    click(".pane-term .zoom");
    vi.advanceTimersByTime(8000);
    expect(el(".spotlight")).toBe(el(".pane-term"));
    click(".pane-term .zoom");
    expect(document.querySelector(".spotlight")).toBeNull();
  });
  it("leaves Escape to an open dialog and otherwise ends the tour", () => {
    const pressEscape = () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
    click("#tour");
    click("#layouts");
    expect(dialog().open).toBe(true);
    expect(pressEscape()).toBe(true);
    expect(el(".spotlight")).toBeTruthy();
    dialog().close();
    expect(pressEscape()).toBe(false);
    expect(document.querySelector(".spotlight")).toBeNull();
    expect(pressEscape()).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
  });
  it.each(["recording", "playback"])(
    "clears %s on split, preserving live panes and installing one set of controls",
    (mode) => {
      const live = terminal();
      if (mode === "playback") {
        record();
        click("#play");
      } else click("#capture");
      click("#tour");
      page.nautilus();
      vi.advanceTimersByTime(8500);
      expect(terminal()).toBe(live);
      expect(el("#play").disabled).toBe(true);
      expect(el("#capture").textContent).toBe("Record");
      expect(document.querySelector(".spotlight")).toBeNull();
      expect(document.querySelectorAll(".review:not([hidden])")).toHaveLength(0);
      for (const pane of document.querySelectorAll(".pane")) {
        expect(pane.querySelectorAll(".review")).toHaveLength(1);
        expect(pane.querySelectorAll(".zoom")).toHaveLength(1);
        expect(pane.querySelectorAll(".runtime")).toHaveLength(1);
        expect(pane.querySelector<HTMLElement>(".pane-screen")?.inert).not.toBe(true);
      }
      expect(vi.getTimerCount()).toBe(0);
    },
  );
  it("sanitizes public pane labels and preserves them on cancel", () => {
    const button = el(".pane-term .runtime");
    const prompt = vi
      .spyOn(window, "prompt")
      .mockReturnValueOnce(`  Go\n\u202e${"a".repeat(40)}`)
      .mockReturnValueOnce(null)
      .mockReturnValueOnce(" ");
    button.click();
    const label = `Go${"a".repeat(30)}`;
    expect(button.textContent).toBe(label);
    expect(el(".pane-term").dataset.label).toBe(label);
    button.click();
    expect(prompt).toHaveBeenLastCalledWith(expect.any(String), label);
    expect(button.textContent).toBe(label);
    button.click();
    expect(button.textContent).toBe("+ label");
  });
});

describe("saved layouts", () => {
  const json = () => el<HTMLTextAreaElement>("#preset-json");
  const name = () => el<HTMLInputElement>("#preset-name");
  const problem = () => el("#problem").textContent;
  it("saves a portable three-terminal layout and replays each pane independently", async () => {
    const leaf = (slot: number, label: string) => ({ pane: "terminal", slot, label });
    const layout = {
      version: 1,
      layout: {
        dir: "row",
        ratio: 0.56,
        first: leaf(1, "Go"),
        second: { dir: "col", ratio: 0.5, first: leaf(2, "Python"), second: leaf(3, "Rust") },
      },
    };
    localStorage.setItem("unrelated", "untouched");
    click("#layouts");
    expect(json().value).not.toContain("private-lease");
    expect(json().value).not.toContain("studio");
    expect(el<HTMLSelectElement>("#saved").length).toBe(1);
    name().value = "  Incident ";
    json().value = JSON.stringify({ ...layout, extra: "not persisted" });
    click("#save");
    expect(problem()).toBe("Saved on this device.");
    expect(name().value).toBe("Incident");
    expect(JSON.parse(localStorage.getItem(`${key}Incident`)!)).toEqual(layout);
    expect(localStorage.getItem("unrelated")).toBe("untouched");
    choose("");
    expect(json().value).toBe(page.exportLayout());
    choose("Incident");
    click("#apply");
    expect(dialog().open).toBe(false);
    vi.advanceTimersByTime(0);
    await Promise.resolve();
    expect(el("#stats").textContent).toBe("3/3 connected");
    expect(JSON.parse(page.exportLayout())).toEqual(layout);
    const terms = document.querySelectorAll<Terminal>("uterm-terminal");
    terms.forEach((term, i) => {
      term.viewportText.mockReturnValue(`waiting ${i}`);
    });
    click("#capture");
    terms.forEach((term, i) => {
      term.viewportText.mockReturnValue(`recovered ${i}`);
    });
    vi.advanceTimersByTime(1000);
    click("#capture");
    click("#play");
    click("#play");
    const visible = () => Array.from(document.querySelectorAll(".review div"), (e) => e.textContent);
    expect(visible()).toEqual(["waiting 0", "waiting 1", "waiting 2"]);
    seek(2, ".review input");
    expect(visible()).toEqual(["recovered 0", "waiting 1", "waiting 2"]);
    const blocked = () => Array.from(document.querySelectorAll<HTMLElement>(".pane-screen")).filter((e) => e.inert);
    expect(blocked()).toHaveLength(3);
    click(".review button");
    expect(blocked()).toHaveLength(2);
    click("#live");
    expect(blocked()).toHaveLength(0);
    page.nautilus();
    expect(terminal()).toBe(terms[0]);
    expect(el("#play").disabled).toBe(true);
  });
  it("requires confirmation before overwriting or removing an existing preset", () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const original = page.exportLayout();
    localStorage.setItem(`${key}Mixed`, original);
    click("#layouts");
    choose("Mixed");
    json().value = original.replace('"label": ""', '"label": "Edited"');
    click("#save");
    expect(confirm).toHaveBeenCalledWith("Replace saved layout?");
    expect(localStorage.getItem(`${key}Mixed`)).toBe(original);
    confirm.mockReturnValueOnce(true);
    click("#save");
    expect(localStorage.getItem(`${key}Mixed`)).toContain("Edited");
    click("#remove");
    expect(confirm).toHaveBeenCalledWith("Delete saved layout?");
    expect(localStorage.getItem(`${key}Mixed`)).toContain("Edited");
    confirm.mockReturnValueOnce(true);
    click("#remove");
    expect(localStorage.getItem(`${key}Mixed`)).toBeNull();
    expect(name().value).toBe("");
    expect(json().value).toBe(original);
    click("#remove");
    expect(confirm).toHaveBeenCalledTimes(4);
  });
  it("rejects malformed layouts and missing sources without disconnecting or clearing replay", () => {
    const live = terminal();
    record();
    click("#layouts");
    name().value = " ";
    click("#save");
    expect(problem()).toContain("Enter a name");
    name().value = "Broken";
    json().value = "not a layout";
    click("#save");
    expect(problem()).toContain("version 1");
    expect(localStorage.length).toBe(0);
    json().value = JSON.stringify({ version: 1, layout: { pane: "vnc", slot: 99, label: "" } });
    click("#apply");
    expect(problem()).toContain("Missing vnc source 99");
    expect(dialog().open).toBe(true);
    expect(terminal()).toBe(live);
    expect(el("#play").disabled).toBe(false);
    expect(timeline().max).toBe("2");
  });
  it("keeps pasted layouts usable if storage is unavailable", () => {
    vi.stubGlobal(
      "localStorage",
      new Proxy(
        {},
        {
          ownKeys() {
            throw new Error("storage unavailable");
          },
        },
      ),
    );
    click("#layouts");
    expect(problem()).toBe("storage unavailable");
    expect(json().value).toBe(page.exportLayout());
    click("#apply");
    expect(dialog().open).toBe(false);
  });
  it("shows an actionable message when another tab deletes a layout", () => {
    localStorage.setItem(`${key}Stale`, page.exportLayout());
    click("#layouts");
    localStorage.removeItem(`${key}Stale`);
    choose("Stale");
    expect(problem()).toBe("This saved layout was removed. Choose another layout.");
    expect(json().value).toBe("");
    choose("");
    expect(problem()).toBe("");
    expect(json().value).toBe(page.exportLayout());
  });
  it("does not leak non-error storage exceptions into the dialog", () => {
    vi.stubGlobal(
      "localStorage",
      new Proxy(
        {},
        {
          ownKeys() {
            throw { detail: "storage failure" };
          },
        },
      ),
    );
    click("#layouts");
    expect(problem()).toBe("Layout unavailable");
    expect(json().value).toBe(page.exportLayout());
  });
  it("reports save errors without closing the dialog or losing edits", () => {
    click("#layouts");
    name().value = "Incident";
    const pending = json().value;
    vi.spyOn(Object.getPrototypeOf(localStorage), "setItem").mockImplementation(() => {
      throw new Error("quota exceeded");
    });
    click("#save");
    expect(problem()).toBe("quota exceeded");
    expect(json().value).toBe(pending);
    expect(dialog().open).toBe(true);
  });
  it("recovers an existing layout even when current panes cannot be exported", () => {
    const original = page.exportLayout();
    localStorage.setItem(`${key}Backup`, original);
    vi.spyOn(page, "exportLayout").mockImplementation(() => {
      throw new Error("source unavailable");
    });
    click("#layouts");
    expect(problem()).toBe("source unavailable");
    expect(json().value).toBe("");
    choose("Backup");
    expect(json().value).toBe(original);
    expect(problem()).toBe("");
  });
});
