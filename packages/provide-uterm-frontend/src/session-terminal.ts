//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { getLogger } from "@provide-io/telemetry";
import type { FitAddonInstance, XTerminal } from "./hijack-codec.js";
import { installTerminalAccess } from "./terminal-access.js";
import { safeLinkHandler } from "./terminal-links.js";
import { observeInterfaceTheme, terminalColors } from "./terminal-themes.js";
import { TerminalViewport } from "./terminal-viewport.js";
import type { XtermRuntime } from "./xterm-runtime.js";

const FONT_SIZE = 13;

/** xterm styling stops at the shadow boundary. Accept the host's CSS or copy
 * the link with its original integrity and crossorigin attributes. */
export function installSessionCss(root: HTMLElement | DocumentFragment, runtime?: XtermRuntime): void {
  const document = root.ownerDocument;
  if (runtime?.stylesheet !== undefined) {
    const css = document.createElement("style");
    css.textContent = runtime.stylesheet;
    root.append(css);
    return;
  }
  const link = document.querySelector<HTMLLinkElement>('link[rel~="stylesheet"][href*="/xterm.css"]');
  if (link) root.append(link.cloneNode());
}

/** Own one session's renderer, observers and accessibility controls. */
export class SessionTerminal {
  private observer?: ResizeObserver;
  private fitAddon?: FitAddonInstance;
  private terminal?: XTerminal;
  private host?: HTMLElement;
  private stopTheme?: () => void;
  private removeAccess?: () => void;
  readonly viewport = new TerminalViewport(() => this.fit());

  constructor(private readonly resized: (cols: number, rows: number) => void) {}

  private readonly fit = (): void => {
    const term = this.terminal;
    if (!term || !this.host) return;
    try {
      if (this.viewport.apply(this.host, term, FONT_SIZE)) return;
      this.fitAddon?.fit();
      if (term.cols > 0 && term.rows > 0) this.resized(term.cols, term.rows);
    } catch {
      getLogger("provide.uterm.frontend").debug({}, "ProvideHijack: fit() failed (best-effort resize)");
    }
  };

  private readonly refitForFonts = (): void => {
    // Refresh cell measurements after a webfont replaces a fallback.
    const options = this.terminal?.options;
    if (!options) return;
    const family = options.fontFamily ?? "monospace";
    options.fontFamily = "monospace";
    options.fontFamily = family;
    this.fit();
  };

  open(host: HTMLElement, runtime?: XtermRuntime): XTerminal {
    const Terminal = runtime?.Terminal ?? (window.Terminal as XtermRuntime["Terminal"] | undefined);
    if (!Terminal) throw new Error("xterm.js not loaded");
    if (!host) throw new Error("terminal container not found");
    this.host = host;
    const term = new Terminal({
      convertEol: false,
      cursorBlink: true,
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
      fontSize: FONT_SIZE,
      theme: terminalColors(),
      allowTransparency: true,
      scrollback: 10000,
      scrollOnUserInput: true,
      linkHandler: safeLinkHandler(),
    });
    this.terminal = term;
    term.open(host);
    this.stopTheme = observeInterfaceTheme(() => { term.options.theme = terminalColors(); });
    this.removeAccess = installTerminalAccess(host, term);
    term.focus();
    const FitAddon = runtime?.FitAddon ?? window.FitAddon?.FitAddon;
    if (FitAddon) {
      this.fitAddon = new FitAddon();
      term.loadAddon(this.fitAddon);
      this.viewport.apply(host, term, FONT_SIZE);
      requestAnimationFrame(this.fit);
      if (typeof ResizeObserver !== "undefined") {
        this.observer = new ResizeObserver(this.fit);
        this.observer.observe(host);
      }
      document.fonts?.addEventListener("loadingdone", this.refitForFonts);
    }

    const links = runtime ? undefined : (window as Window & {
      WebLinksAddon?: { WebLinksAddon: new () => unknown };
    }).WebLinksAddon;
    if (links) {
      try {
        term.loadAddon(new links.WebLinksAddon());
      } catch {
        getLogger("provide.uterm.frontend").warn({}, "ProvideHijack: WebLinksAddon failed to load (optional addon, skipping)");
      }
    }
    return term;
  }

  dispose(): void {
    this.stopTheme?.();
    this.removeAccess?.();
    this.observer?.disconnect();
    this.viewport.detach();
    document.fonts?.removeEventListener("loadingdone", this.refitForFonts);
    delete this.observer;
    delete this.fitAddon;
    delete this.stopTheme;
    delete this.removeAccess;
    delete this.terminal;
    delete this.host;
  }
}
