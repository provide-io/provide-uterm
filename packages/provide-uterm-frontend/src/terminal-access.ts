//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Keep shell keys intact. Ctrl+Shift+F6 is reserved only inside the xterm
 * input. The temporary button is outside xterm and participates in normal
 * page navigation in both directions, including in a chromeless pane. */
export function installTerminalAccess(
  container: HTMLElement,
  terminal: { focus(): void; options: object },
): () => void {
  const input = container.querySelector<HTMLTextAreaElement>(".xterm-helper-textarea");
  if (!input) return () => {};

  const doc = container.ownerDocument;
  const box = doc.createElement("div");
  box.className = "ut-terminal-access";
  box.hidden = true;
  Object.assign(box.style, {
    position: "absolute", insetInlineEnd: "8px", bottom: "8px", zIndex: "30",
    maxWidth: "calc(100% - 16px)", boxSizing: "border-box", borderRadius: "6px",
    color: "var(--ut-text, #eef6f4)", background: "var(--ut-panel, #101e27)",
    border: "1px solid var(--ut-line, #304653)", padding: "4px 7px",
    font: "500 12px/1.6 var(--ut-ui, system-ui, sans-serif)", pointerEvents: "none",
  });
  const hint = doc.createElement("span");
  const toggle = doc.createElement("button");
  toggle.type = "button";
  toggle.textContent = "Screen reader";
  toggle.hidden = true;
  toggle.setAttribute("aria-description", "Tab or Shift+Tab to leave the terminal. Escape to return to typing.");
  const options = terminal.options as { screenReaderMode?: boolean };
  const reflect = () => {
    toggle.setAttribute("aria-pressed", String(!!options.screenReaderMode));
    toggle.textContent = options.screenReaderMode ? "Screen reader on" : "Screen reader off";
  };
  Object.assign(toggle.style, {
    background: "var(--ut-raised, #182b36)", color: "inherit", font: "inherit",
    margin: "3px 8px 3px 0", border: "0", borderRadius: "3px", minHeight: "30px",
    outline: "2px solid var(--ut-info, #8acaff)", cursor: "pointer",
  });
  box.append(toggle, hint);
  container.append(box);

  const originalTabIndex = input.tabIndex;
  input.setAttribute("aria-keyshortcuts", "Control+Shift+F6");
  input.setAttribute("aria-description", "Control Shift F6 for page navigation and screen reader mode.");
  const showHint = () => {
    hint.textContent = "Ctrl+Shift+F6 · Leave terminal";
    box.hidden = false;
  };
  const hideHint = () => { box.hidden = true; };
  let navigationFrame: number | undefined;
  const dismiss = () => {
    if (navigationFrame !== undefined) cancelAnimationFrame(navigationFrame);
    navigationFrame = undefined;
    if (box.hasAttribute("popover")) {
      box.hidePopover();
      box.removeAttribute("popover");
      box.style.position = "absolute";
    }
    hideHint();
    toggle.hidden = true;
    box.style.pointerEvents = "none";
    input.tabIndex = originalTabIndex;
  };
  const shortcut = (event: KeyboardEvent) => {
    if (event.target !== input) return;
    hideHint();
    if (event.key !== "F6" || !event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey ||
      event.isComposing || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    // Blur first so the ordinary blur handler cannot hide the new target.
    input.blur();
    input.tabIndex = -1;
    reflect();
    hint.textContent = "Tab to leave · Esc to return";
    box.style.pointerEvents = "auto";
    toggle.hidden = false;
    box.hidden = false;
    // Very short split panes clip their entire lower edge. Use the top layer
    // only in this case, without changing the number of terminal rows.
    if (container.clientHeight < box.offsetHeight + 8 && typeof box.showPopover === "function") {
      box.setAttribute("popover", "manual");
      Object.assign(box.style, { position: "fixed", top: "auto", insetInlineStart: "auto", margin: "0" });
      box.showPopover();
    }
    toggle.focus();
    toggle.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  };
  toggle.onclick = () => {
    options.screenReaderMode = !options.screenReaderMode;
    reflect();
  };
  toggle.onkeydown = event => {
    if (event.key === "Tab") {
      // Some browsers leave focus on the last button in a shadow root.
      // Give native navigation priority, then return to local controls.
      if (navigationFrame !== undefined) cancelAnimationFrame(navigationFrame);
      navigationFrame = requestAnimationFrame(() => {
        navigationFrame = undefined;
        if (!toggle.matches(":focus") || !doc.hasFocus()) return;
        const root = container.getRootNode() as Document | ShadowRoot;
        const target = root.querySelector<HTMLElement>(".hijack-toolbar button:enabled:not([hidden])")
          ?? container.closest(".pane")?.querySelector<HTMLElement>(".pane-btn:enabled")
          ?? doc.querySelector<HTMLElement>(".ut-commands");
        if (target) target.focus();
        else toggle.blur();
      });
    }
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      terminal.focus();
    }
  };
  toggle.onblur = dismiss;
  container.addEventListener("keydown", shortcut, true);
  input.addEventListener("focus", showHint);
  input.addEventListener("blur", hideHint);
  return () => {
    container.removeEventListener("keydown", shortcut, true);
    input.removeEventListener("focus", showHint);
    input.removeEventListener("blur", hideHint);
    dismiss();
    box.remove();
  };
}
