//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { renderStarters } from "./panel-workspaces.js";
import type { PanelsPage } from "./panels.js";
import { layoutPrefix as prefix, takeLayoutRequest, validLayoutName } from "./workspace-handoff.js";

type Sample = { text: string } | { image: string } | null;
interface Frame {
  at: number;
  samples: Sample[];
}
function sample(pane: HTMLElement): Sample {
  if (pane.dataset.state !== "connected") return null;
  // A single pane can disconnect while the other live sources are sampled.
  try {
    const terminal = pane.querySelector("uterm-terminal");
    if (terminal) return { text: terminal.viewportText() };
    const source = pane.querySelector("canvas");
    if (!source?.width || !source.height) return null;
    const scale = Math.min(1, 960 / source.width, 720 / source.height);
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(source.width * scale));
    canvas.height = Math.max(1, Math.round(source.height * scale));
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;
    ctx.drawImage(source, 0, 0, canvas.width, canvas.height);
    return { image: canvas.toDataURL("image/jpeg", 0.72) };
  } catch {
    return null;
  }
}
function seconds(ms: number) {
  return `${(ms / 1000).toFixed(1)}s`;
}
function get<T extends HTMLElement = HTMLButtonElement>(id: string) {
  return document.getElementById(id) as T;
}
function button(title: string, text: string, click: () => void) {
  const el = document.createElement("button");
  el.type = "button";
  el.title = title;
  el.setAttribute("aria-label", title);
  el.textContent = text;
  el.onclick = click;
  return el;
}

export class Director {
  private panes: HTMLElement[] = [];
  private frames: Frame[] = [];
  private bytes = 0;
  private recording: number | undefined;
  private playback: number | undefined;
  private tour: number | undefined;
  private timeline = get<HTMLInputElement>("timeline");
  constructor(
    private stage: HTMLElement,
    controls: HTMLElement,
    page: PanelsPage,
  ) {
    const restore = get("restore-layout");
    const layoutStatus = get("workspace-layout");
    const describe = (text: string) => {
      layoutStatus.textContent = text;
      layoutStatus.title = text;
      layoutStatus.hidden = !text;
    };
    const refreshRestore = () => {
      restore.hidden = true;
      try {
        const key = localStorage.getItem(recent);
        if (!validLayoutName(key)) return;
        const text = localStorage.getItem(prefix + key);
        if (!text) return;
        const layout = page.normalizeLayout(text);
        restore.textContent = `Restore ${key}`;
        restore.title = "Reconnect panes using this link’s sources";
        restore.hidden = false;
        restore.onclick = () => {
          try {
            if (localStorage.getItem(prefix + key) === text) {
              page.restoreLayout(layout);
              describe(`Layout · ${key}`);
              return;
            }
          } catch {
            // Storage can disappear while the page is open.
          }
          refreshRestore();
        };
      } catch {
        // Storage is optional. Incompatible source slots cannot be restored here.
      }
    };
    refreshRestore();
    get("layouts").onclick = () => openLayouts(page, refreshRestore);
    const selectPane = (event: Event) => {
      if (event.target instanceof Element) {
        const pane = event.target.closest<HTMLElement>(".pane");
        if (pane) this.activate(pane);
      }
    };
    stage.addEventListener("focusin", selectPane);
    stage.addEventListener("pointerdown", selectPane);
    get("next-pane").onclick = () => {
      const current = this.panes.findIndex((pane) => pane.classList.contains("active"));
      const next = this.panes[(current + 1) % this.panes.length];
      this.focus(next);
      next?.querySelector<HTMLButtonElement>(".zoom")?.focus();
    };
    // Layout changes dispose snapshots. Protect a recording against an accidental split.
    const protectReplay = (event: Event) => {
      if (!this.frames.length || !(event.target instanceof Element)) return;
      if (!event.target.closest("#panels-nautilus, .pane-btn:not(.zoom)")) return;
      if (!window.confirm("Changing the layout will clear this tab’s replay. Continue?")) {
        event.preventDefault();
        event.stopImmediatePropagation();
      }
    };
    stage.addEventListener("click", protectReplay, true);
    get("panels-nautilus").addEventListener("click", protectReplay, true);
    get("tour").onclick = () => this.startTour();
    get("capture").onclick = () => this.record();
    get("play").onclick = () => this.play();
    get("live").onclick = () => {
      this.live();
      get("play").focus();
    };
    get("discard").onclick = () => {
      this.clear();
      (get("capture").disabled ? get("layouts") : get("capture")).focus();
    };
    controls.addEventListener("keydown", (event) => {
      if (!(event.target instanceof HTMLButtonElement) || event.altKey || event.ctrlKey || event.metaKey) return;
      const step = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
      if (!step) return;
      const buttons = Array.from(controls.querySelectorAll<HTMLButtonElement>("button:enabled:not([hidden])"));
      const index = buttons.indexOf(event.target);
      event.preventDefault();
      buttons[(index + step + buttons.length) % buttons.length]?.focus();
    });
    this.timeline.oninput = () => {
      this.pause();
      this.show(Number(this.timeline.value));
    };
    stage.addEventListener("panels-reset", () => {
      describe("");
      this.focus();
      this.clear();
    });
    stage.addEventListener("panels-ready", () => {
      this.prepare();
      get("workspace-status").textContent =
        `Layout updated. ${this.panes.length} ${this.panes.length === 1 ? "pane" : "panes"}.`;
    });
    document.addEventListener(
      "keydown",
      (e) => {
        if (e.target instanceof Element && e.target.closest("uterm-terminal, .pane-vnc canvas")) return;
        const tools = e.target instanceof Element && e.target.closest(".desktop-tools");
        if (tools && (tools.querySelector("[aria-pressed=true]") || tools.querySelector("select")?.value)) return;
        if (e.key === "Escape" && stage.querySelector(".spotlight") && !document.querySelector("dialog[open]")) {
          e.stopPropagation();
          e.preventDefault();
          this.focus();
        }
      },
      true,
    );
    new MutationObserver(() => this.stats()).observe(stage, {
      subtree: true,
      attributes: true,
      attributeFilter: ["data-state"],
    });
    controls.title = "Record samples this tab only. Changing the layout clears replay.";
    this.prepare();
    const request = takeLayoutRequest();
    if (request) {
      if ("problem" in request) describe(request.problem);
      else {
        try {
          page.restoreLayout(request.plan);
          describe(`Layout · ${request.name}`);
        } catch {
          describe("Saved layout unavailable. Check the terminal sources in Layouts.");
        }
      }
    }
  }
  private prepare() {
    this.panes = Array.from(this.stage.querySelectorAll<HTMLElement>(".pane"));
    this.activate(this.panes.find((pane) => pane.classList.contains("active")) ?? this.panes[0]);
    get("next-pane").disabled = get("tour").disabled = this.panes.length < 2;
    for (const pane of this.panes) {
      if (pane.querySelector(".zoom")) continue;
      const bar = pane.querySelector<HTMLElement>(".pane-bar");
      const label = button("Set runtime or participant label", "", () => {
        const name = window.prompt("Public label, e.g. Go · June", pane.dataset.label);
        if (name !== null) {
          pane.dataset.label = name
            .trim()
            .replace(/[\p{Cc}\p{Cf}]/gu, "")
            .slice(0, 32);
          update();
        }
      });
      const update = () => {
        label.textContent = pane.dataset.label || "+ label";
        label.setAttribute("aria-label", `${label.textContent} · Edit label for ${bar?.title}`);
        pane.setAttribute("aria-label", [bar?.title, pane.dataset.label].filter(Boolean).join(" · "));
      };
      update();
      label.className = "runtime";
      label.dataset.testid = "pane-label";
      const zoom = button("Toggle pane focus", "⛶", () =>
        this.focus(pane.classList.contains("spotlight") ? undefined : pane),
      );
      zoom.className = "pane-btn zoom";
      zoom.dataset.testid = "pane-focus";
      zoom.setAttribute("aria-pressed", "false");
      zoom.setAttribute("aria-label", `Focus ${bar?.title}`);
      bar?.insertBefore(label, bar.querySelector(".pane-name,.pane-badge"));
      bar?.insertBefore(zoom, bar.querySelector(".pane-btn"));
      const review = document.createElement("div");
      review.className = "review";
      review.dataset.testid = "pane-replay";
      review.setAttribute("role", "group");
      review.setAttribute("aria-label", `Replay for ${bar?.title}`);
      review.hidden = true;
      const content = document.createElement("div");
      content.tabIndex = 0;
      content.dataset.testid = "replay-content";
      const seek = document.createElement("input");
      seek.type = "range";
      seek.dataset.testid = "pane-seek";
      seek.min = "0";
      seek.setAttribute("aria-label", "Seek this pane only");
      seek.oninput = () => {
        this.pause();
        this.draw(pane, Number(seek.value));
      };
      const back = button("Return this pane to live", "Live", () => {
        this.pause();
        this.uncover(pane);
        zoom.focus();
        get("live").disabled = !this.stage.querySelector(".review:not([hidden])");
      });
      const footer = document.createElement("footer");
      const output = document.createElement("output");
      output.setAttribute("aria-live", "off");
      footer.append(output, seek, back);
      review.append(content, footer);
      pane.append(review);
    }
    this.stats();
  }
  private activate(target?: HTMLElement) {
    for (const pane of this.panes) {
      pane.classList.toggle("active", pane === target);
    }
  }
  private focus(target?: HTMLElement, touring = false) {
    if (target) this.activate(target);
    if (!touring) {
      window.clearInterval(this.tour);
      this.tour = undefined;
      get("tour").textContent = "Tour";
    }
    for (const pane of this.panes) {
      pane.inert = !!target && pane !== target;
      pane.classList.toggle("spotlight", pane === target);
      const zoom = pane.querySelector<HTMLButtonElement>(".zoom");
      if (zoom) {
        zoom.setAttribute("aria-pressed", String(pane === target));
        zoom.title = pane === target ? "Return to grid (Escape)" : "Focus this pane";
        zoom.setAttribute(
          "aria-label",
          `${pane === target ? "Return to grid from" : "Focus"} ${pane.getAttribute("aria-label")}`,
        );
        zoom.textContent = pane === target ? "⊟" : "⛶";
      }
    }
  }
  private startTour() {
    if (this.tour !== undefined) {
      this.focus();
      return;
    }
    let index = 0;
    const advance = () => {
      // Keep keyboard focus reachable if a visitor entered the touring pane.
      if (this.stage.contains(document.activeElement)) {
        this.focus();
        return;
      }
      const pane = this.panes[index++];
      if (pane) this.focus(pane, true);
      else this.focus();
    };
    get("tour").textContent = "End tour";
    this.tour = window.setInterval(advance, 3500);
    advance();
  }
  private stats() {
    const connected = this.panes.filter((p) => p.dataset.state === "connected").length;
    const last = this.frames[this.frames.length - 1];
    const size =
      this.bytes < 1048576 ? `${Math.ceil(this.bytes / 1024)} KiB` : `${(this.bytes / 1048576).toFixed(1)} MiB`;
    get("stats").textContent =
      `${connected}/${this.panes.length} connected${last ? ` · ${seconds(last.at)} · ${size}` : ""}`;
    const empty = !this.frames.length;
    this.timeline.hidden = empty;
    get("restore-layout").disabled = !empty;
    get("play").hidden = get("live").hidden = get("discard").hidden = empty || this.recording !== undefined;
    this.timeline.setAttribute("aria-valuetext", seconds(this.frames[Number(this.timeline.value)]?.at ?? 0));
    get("capture").disabled = !connected && this.recording === undefined;
  }
  private record() {
    if (this.recording !== undefined) {
      this.stop();
      return;
    }
    if (this.frames.length && !window.confirm("Replace this tab’s replay?")) return;
    this.clear();
    const start = performance.now();
    const tick = () => {
      const at = performance.now() - start;
      if (at > 180000) {
        this.stop();
        return;
      }
      const samples = this.panes.map(sample);
      const size = samples.reduce((n, s) => n + (s ? ("text" in s ? s.text : s.image).length * 2 : 0), 0);
      if (this.bytes + size > 33554432) {
        this.stop();
        return;
      }
      this.bytes += size;
      this.frames.push({ at, samples });
      this.timeline.max = String(this.frames.length - 1);
      this.timeline.value = this.timeline.max;
      this.stats();
    };
    this.recording = window.setInterval(tick, 500);
    get("workspace-status").textContent = "Recording this tab.";
    get("capture").textContent = "Stop";
    get("capture").classList.add("on");
    tick();
  }
  private stop() {
    if (this.recording !== undefined) get("workspace-status").textContent = "Recording stopped.";
    window.clearInterval(this.recording);
    this.recording = undefined;
    get("capture").textContent = "Record";
    get("capture").classList.remove("on");
    this.timeline.disabled = get("play").disabled = get("discard").disabled = !this.frames.length;
    this.stats();
  }
  private draw(pane: HTMLElement, index: number) {
    const frame = this.frames[index];
    if (!frame) return;
    const s = frame.samples[this.panes.indexOf(pane)];
    const screen = pane.querySelector<HTMLElement>(".pane-screen");
    const review = pane.querySelector<HTMLElement>(".review");
    if (!screen || !review) return;
    const display = review.querySelector("div");
    const seek = review.querySelector("input");
    const stamp = review.querySelector("output");
    if (!display || !seek || !stamp) return;
    screen.inert = true;
    this.setLiveControls(pane, true);
    screen.style.visibility = "hidden";
    review.hidden = false;
    get("live").disabled = false;
    if (s && "image" in s) {
      const img = new Image();
      img.alt = "Desktop replay";
      img.src = s.image;
      display.replaceChildren(img);
    } else display.textContent = s?.text ?? "No frame available";
    stamp.textContent = `Replay ${seconds(frame.at)}`;
    seek.max = this.timeline.max;
    seek.value = String(index);
    seek.setAttribute("aria-valuetext", seconds(frame.at));
  }
  private show(index: number) {
    this.timeline.value = String(index);
    this.timeline.setAttribute("aria-valuetext", seconds(this.frames[index]?.at ?? 0));
    for (const pane of this.panes) this.draw(pane, index);
  }
  private pause() {
    window.clearTimeout(this.playback);
    this.playback = undefined;
    get("play").textContent = "Play";
  }
  private play() {
    if (this.playback !== undefined) {
      this.pause();
      return;
    }
    let i = Number(this.timeline.value);
    if (i >= this.frames.length - 1) i = 0;
    const advance = () => {
      this.show(i);
      const current = this.frames[i++];
      const next = this.frames[i];
      if (!current || !next) {
        this.pause();
        return;
      }
      this.playback = window.setTimeout(advance, next.at - current.at);
    };
    get("play").textContent = "Pause";
    advance();
  }
  private setLiveControls(pane: HTMLElement, reviewing: boolean) {
    for (const el of pane.querySelectorAll<HTMLElement>(
      ".shared-location,.pane-people,.pane-preferences,.desktop-tools",
    )) {
      el.inert = reviewing;
    }
  }
  private uncover(pane: HTMLElement) {
    const screen = pane.querySelector<HTMLElement>(".pane-screen");
    const review = pane.querySelector<HTMLElement>(".review");
    if (!screen || !review) return;
    screen.inert = false;
    this.setLiveControls(pane, false);
    screen.style.visibility = "";
    review.hidden = true;
    review.querySelector("div")?.replaceChildren();
  }
  private live() {
    this.pause();
    for (const pane of this.panes) this.uncover(pane);
    get("live").disabled = true;
  }
  private clear() {
    this.live();
    this.frames = [];
    this.bytes = 0;
    this.timeline.max = this.timeline.value = "0";
    this.stop();
  }
}

const recent = "uterm.recent-layout.v1";

function openLayouts(page: PanelsPage, refreshRestore: () => void) {
  const dialog = get<HTMLDialogElement>("presets");
  const select = get<HTMLSelectElement>("saved");
  const name = get<HTMLInputElement>("preset-name");
  const json = get<HTMLTextAreaElement>("preset-json");
  const problem = get("problem");
  const list = get("starters");
  const counts = page.sourceCounts;
  get("source-counts").textContent =
    `Available here · ${counts.terminal} terminal${counts.terminal === 1 ? "" : "s"} (T) · ${counts.vnc} desktop${counts.vnc === 1 ? "" : "s"} (D)`;
  function highlight(active: string) {
    for (const button of list.querySelectorAll("button")) {
      button.setAttribute("aria-pressed", String(button.querySelector("strong")?.textContent === active));
    }
  }
  renderStarters(list, counts, (title, text) => {
    select.querySelector(":disabled")?.remove();
    const placeholder = new Option(title, "");
    placeholder.disabled = true;
    select.add(placeholder);
    select.selectedIndex = placeholder.index;
    get("remove").disabled = true;
    name.value = title;
    json.value = text;
    problem.textContent = "";
    highlight(title);
  });
  json.oninput = () => highlight("");
  function run(action: () => void) {
    problem.textContent = "";
    try {
      action();
    } catch (error) {
      problem.textContent = error instanceof Error ? error.message : "Layout unavailable";
    }
  }
  function refresh() {
    select.length = 1;
    for (const key of Object.keys(localStorage).sort()) {
      if (!key.startsWith(prefix)) continue;
      const title = key.slice(prefix.length);
      if (validLayoutName(title)) select.add(new Option(title, title));
    }
  }
  function load() {
    select.querySelector(":disabled")?.remove();
    highlight("");
    get("remove").disabled = !select.value;
    name.value = select.value;
    json.value = "";
    run(() => {
      const value = select.value ? localStorage.getItem(prefix + select.value) : page.exportLayout();
      if (value === null) throw new Error("This saved layout was removed. Choose another layout.");
      json.value = value;
    });
  }
  select.onchange = load;
  name.onkeydown = (event) => {
    if (event.key === "Enter" && !event.isComposing) {
      event.preventDefault();
      get("save").click();
    }
  };
  get("save").onclick = () =>
    run(() => {
      const key = name.value
        .trim()
        .replace(/[\p{Cc}\p{Cf}]/gu, "")
        .slice(0, 48)
        .trim();
      if (!key) {
        name.focus();
        throw new Error("Enter a name first.");
      }
      const value = page.normalizeLayout(json.value);
      if (localStorage.getItem(prefix + key) && !window.confirm("Replace saved layout?")) return;
      localStorage.setItem(prefix + key, value);
      localStorage.setItem(recent, key);
      refreshRestore();
      refresh();
      select.value = key;
      load();
      problem.textContent = "Saved on this device.";
    });
  get("remove").onclick = () =>
    run(() => {
      if (!select.value || !window.confirm("Delete saved layout?")) return;
      localStorage.removeItem(prefix + select.value);
      if (localStorage.getItem(recent) === select.value) localStorage.removeItem(recent);
      refreshRestore();
      refresh();
      load();
      select.focus();
    });
  get("apply").onclick = () =>
    run(() => {
      page.restoreLayout(json.value);
      dialog.close();
      get("layouts").focus();
    });
  select.value = "";
  load();
  if (!problem.textContent) run(refresh);
  else
    try {
      refresh();
    } catch {
      /* storage disabled */
    }
  dialog.showModal();
}
