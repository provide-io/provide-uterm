//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import type { PanelsPage } from "./panels.js";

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
    get("layouts").onclick = () => openLayouts(page);
    get("tour").onclick = () => this.startTour();
    get("capture").onclick = () => this.record();
    get("play").onclick = () => this.play();
    get("live").onclick = () => this.live();
    get("discard").onclick = () => this.clear();
    this.timeline.oninput = () => {
      this.pause();
      this.show(Number(this.timeline.value));
    };
    stage.addEventListener("panels-reset", () => {
      this.focus();
      this.clear();
    });
    stage.addEventListener("panels-ready", () => this.prepare());
    document.addEventListener(
      "keydown",
      (e) => {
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
  }
  private prepare() {
    this.panes = Array.from(this.stage.querySelectorAll<HTMLElement>(".pane"));
    for (const pane of this.panes) {
      if (pane.querySelector(".zoom")) continue;
      const bar = pane.querySelector(".pane-bar");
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
      };
      update();
      label.className = "runtime";
      const zoom = button("Toggle pane focus", "⛶", () =>
        this.focus(pane.classList.contains("spotlight") ? undefined : pane),
      );
      zoom.className = "pane-btn zoom";
      bar?.insertBefore(label, bar.querySelector(".pane-name,.pane-badge"));
      bar?.insertBefore(zoom, bar.querySelector(".pane-btn"));
      const review = document.createElement("section");
      review.className = "review";
      review.hidden = true;
      const content = document.createElement("div");
      const seek = document.createElement("input");
      seek.type = "range";
      seek.min = "0";
      seek.setAttribute("aria-label", "Seek this pane only");
      seek.oninput = () => {
        this.pause();
        this.draw(pane, Number(seek.value));
      };
      const back = button("Return this pane to live", "Live", () => {
        this.pause();
        this.uncover(pane);
        get("live").disabled = !this.stage.querySelector(".review:not([hidden])");
      });
      const footer = document.createElement("footer");
      footer.append(document.createElement("output"), seek, back);
      review.append(content, footer);
      pane.append(review);
    }
    this.stats();
  }
  private focus(target?: HTMLElement, touring = false) {
    if (!touring) {
      window.clearInterval(this.tour);
      this.tour = undefined;
      get("tour").textContent = "Tour";
    }
    for (const pane of this.panes) {
      pane.inert = !!target && pane !== target;
      pane.classList.toggle("spotlight", pane === target);
      pane.querySelector(".zoom")?.setAttribute("aria-pressed", String(pane === target));
    }
  }
  private startTour() {
    if (this.tour !== undefined) {
      this.focus();
      return;
    }
    let index = 0;
    const advance = () => {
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
    get("capture").textContent = "● Stop";
    get("capture").classList.add("on");
    tick();
  }
  private stop() {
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
  }
  private show(index: number) {
    this.timeline.value = String(index);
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
  private uncover(pane: HTMLElement) {
    const screen = pane.querySelector<HTMLElement>(".pane-screen");
    const review = pane.querySelector<HTMLElement>(".review");
    if (!screen || !review) return;
    screen.inert = false;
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

function openLayouts(page: PanelsPage) {
  const dialog = get<HTMLDialogElement>("presets");
  const select = get<HTMLSelectElement>("saved");
  const name = get<HTMLInputElement>("preset-name");
  const json = get<HTMLTextAreaElement>("preset-json");
  const problem = get("problem");
  const prefix = "uterm.layout.v1.";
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
      if (key.startsWith(prefix)) select.add(new Option(key.slice(prefix.length), key.slice(prefix.length)));
    }
  }
  function load() {
    name.value = select.value;
    json.value = "";
    run(() => {
      const value = select.value ? localStorage.getItem(prefix + select.value) : page.exportLayout();
      if (value === null) throw new Error("This saved layout was removed. Choose another layout.");
      json.value = value;
    });
  }
  select.onchange = load;
  get("save").onclick = () =>
    run(() => {
      const key = name.value.trim();
      if (!key) throw new Error("Enter a name first.");
      const value = page.normalizeLayout(json.value);
      if (localStorage.getItem(prefix + key) && !window.confirm("Replace saved layout?")) return;
      localStorage.setItem(prefix + key, value);
      refresh();
      select.value = key;
      load();
      problem.textContent = "Saved on this device.";
    });
  get("remove").onclick = () =>
    run(() => {
      if (!select.value || !window.confirm("Delete saved layout?")) return;
      localStorage.removeItem(prefix + select.value);
      refresh();
      load();
    });
  get("apply").onclick = () =>
    run(() => {
      page.restoreLayout(json.value);
      dialog.close();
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
