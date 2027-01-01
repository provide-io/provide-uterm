//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Shared by standalone pages and React. Never infer authority from a URL.
// Only offer operations already enabled by the current view.
interface Destination { label: string; terms: string; href: string }
interface Command { label: string; terms: string; run: () => void }
const themes = ["dark", "light", "system", "contrast"] as const;
const themeKey = "uterm.interface.theme";
function restoreTheme() {
  try {
    const choice = themes.find(t => t === localStorage.getItem(themeKey));
    if (choice) document.documentElement.dataset.utTheme = choice;
  } catch { /* Storage is optional in private and embedded contexts. */ }
}

const actions = [
  ["#hijack", "Take control", "type exclusive"],
  ["#release", "Give back control", "release hand off"],
  ["#analyze", "Analyze screen", "analysis terminal"],
  ["#resync", "Refresh terminal", "resync redraw"],
  ["#reconnect", "Reconnect now", "retry"],
  ["#returnlive", "Return to live", "scroll bottom"],
  ["#kbdtoggle", "Toggle keyboard controls", "keys input"],
  ["#vnc-connect", "Connect to desktop", "vnc remote retry"],
  ["#layouts", "Choose a workspace", "layouts save restore presets"],
  ["#panels-nautilus", "Split layout", "pane add terminal desktop"],
  ["#restore-layout", "Restore saved workspace", "layout previous"],
  ["#next-pane", "Focus next pane", "switch window"],
  ["#tour", "Toggle tour", "presentation"],
  ["#capture", "Record", "capture history recording"],
  ["#play", "Play", "replay history"],
  ["#live", "Return to live", "stop playback"],
  [".pane.active .pane-preferences, #app .gear-btn", "Terminal settings", "color font size"],
  [".pane.active .shared-location .follow", "Follow", "location scroll"],
  [".pane.active .shared-location .return-live", "Return to live", "scroll bottom"],
  [".pane.active .shared-location .share", "Share view", "location scroll"],
] as const;

function available(destinations: Destination[]): Command[] {
  const choices: Command[] = [];
  const session = document.querySelector("uterm-session")?.shadowRoot;
  function add(control: HTMLElement, label: string, terms: string, valid = () => true) {
    const enabled = () => control.isConnected && !control.matches(":disabled") &&
      !control.closest("[hidden],[inert]") && control.getClientRects().length > 0;
    if (enabled()) choices.push({ label, terms, run: () => { if (enabled() && valid()) control.click(); } });
  }
  for (const [selector, label, terms] of actions) {
    const button = session?.querySelector<HTMLElement>(selector) ?? document.querySelector<HTMLElement>(selector);
    if (button) {
      const dynamic = ["Record", "Play", "Follow", "Share view"].includes(label);
      const current = (button.textContent ?? label).trim();
      const text = label === "Record" ? (current === "Stop" ? "Stop recording" : "Start recording") : current;
      add(button, dynamic ? text : label, terms);
    }
  }
  const edges = session?.querySelector("uterm-edge-indicators")?.shadowRoot;
  for (const marker of (edges ?? document).querySelectorAll<HTMLButtonElement>(
    ".dm-edge-name, .pane.active .view-track button"
  )) {
    const peer = marker.closest("[data-user-id]")?.getAttribute("data-user-id");
    const label = marker.getAttribute("aria-label");
    if (label) add(marker, label, "person scroll location", () =>
      !peer || marker.closest("[data-user-id]")?.getAttribute("data-user-id") === peer);
  }
  for (const link of document.querySelectorAll<HTMLElement>("[data-command]")) {
    if (link.dataset.command) add(link, link.dataset.command,
      link.dataset.uxAction === "copy-session" ? "invite share session" : "session");
  }
  for (const { label, terms, href } of destinations) {
    choices.push({ label, terms, run: () => window.location.assign(href) });
  }
  for (const theme of themes) {
    const current = document.documentElement.dataset.utTheme ?? "dark";
    choices.push({
      label: `Interface · ${theme === "contrast" ? "high contrast" : theme}${theme === current ? " ✓" : ""}`,
      terms: "appearance colors theme display",
      run: () => {
        document.documentElement.dataset.utTheme = theme;
        try { localStorage.setItem(themeKey, theme); } catch { /* Session preference only. */ }
      },
    });
  }
  return choices;
}

export function mountCommands(host: Element | null, destinations: Destination[] = []) {
  if (!host) return () => {};
  restoreTheme();
  const trigger = document.createElement("button");
  trigger.type = "button";
  trigger.className = "ut-commands";
  trigger.setAttribute("aria-keyshortcuts", "Control+k Meta+k");
  trigger.title = "Find an action (Ctrl or ⌘ K outside the terminal)";
  trigger.setAttribute("aria-label", "Find an action");
  trigger.setAttribute("aria-haspopup", "dialog");
  host.append(trigger);

  const dialog = document.createElement("dialog");
  dialog.dataset.testid = "command-palette";
  dialog.className = "ut-palette";
  dialog.setAttribute("aria-label", "Find an action");
  const search = document.createElement("input");
  search.placeholder = "Search actions or change theme…";
  search.autocomplete = "off";
  search.setAttribute("aria-label", "Search actions");
  search.setAttribute("role", "combobox");
  search.setAttribute("aria-expanded", "true");
  search.setAttribute("aria-controls", "ut-options");
  const list = document.createElement("div");
  list.id = "ut-options";
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Actions");
  const hint = document.createElement("p");
  hint.textContent = "↑ ↓  Navigate     ↵  Select     Esc  Close";
  const close = document.createElement("button");
  close.type = "button";
  close.textContent = "Close";
  close.onclick = () => dialog.close();
  const result = document.createElement("span");
  result.setAttribute("role", "status");
  result.className = "ut-sr";
  dialog.append(search, close, list, hint, result);
  document.body.append(dialog);
  let index = 0;
  let matches: Command[] = [];
  function select(i: number) {
    if (!matches.length) return;
    index = (i + matches.length) % matches.length;
    Array.from(list.children).forEach((el, j) => {
      el.setAttribute("aria-selected", String(index === j));
      if (index === j) {
        search.setAttribute("aria-activedescendant", el.id);
        el.scrollIntoView({ block: "nearest" });
      }
    });
  }
  function choose(i: number) {
    const action = matches[i];
    if (!action) return;
    dialog.close();
    action.run();
  }
  function filter() {
    const terms = search.value.toLowerCase().trim().split(/\s+/);
    matches = available(destinations).filter(c => terms.every(t => (`${c.label} ${c.terms}`).toLowerCase().includes(t)));
    search.removeAttribute("aria-activedescendant");
    list.replaceChildren();
    result.textContent = matches.length ? `${matches.length} actions` : "No actions found";
    if (!matches.length) list.textContent = "No actions found. Try another word.";
    matches.forEach((command, i) => {
      const row = document.createElement("div");
      row.id = `ut-option-${i}`;
      row.setAttribute("role", "option");
      row.textContent = command.label;
      row.onclick = () => choose(i);
      list.append(row);
    });
    select(0);
  }
  search.oninput = filter;
  search.onkeydown = e => {
    if (e.isComposing) return;
    if (e.key === "Enter") choose(index);
    else if (e.key === "ArrowDown" || e.key === "ArrowUp") select(index + (e.key === "ArrowDown" ? 1 : -1));
    else return;
    e.preventDefault();
  };
  trigger.onclick = () => {
    search.value = "";
    dialog.showModal();
    search.focus();
    filter();
  };
  const shortcut = (e: KeyboardEvent) => {
    if (e.defaultPrevented || e.isComposing || e.altKey || e.shiftKey || !(e.ctrlKey || e.metaKey) ||
      e.key.toLowerCase() !== "k" || document.querySelector("dialog[open]") ||
      e.composedPath().some(n => n instanceof Element && n.matches(
        "input, textarea, select, [contenteditable], .xterm, canvas, uterm-session, uterm-terminal, .vnc-screen"
      ))) return;
    e.preventDefault();
    trigger.click();
  };
  document.addEventListener("keydown", shortcut);
  return () => {
    document.removeEventListener("keydown", shortcut);
    dialog.remove();
    trigger.remove();
  };
}
