//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { Stream } from "../vt/index.ts";
import type { RepaintScreen } from "./repaint-screen.ts";

const ESC = "\x1b";
const CSI = "\x1b[";
const MAX_CSI = 1024;

export interface TerminalColours {
  /** OSC 10 response, as #RRGGBB. No response if omitted. */
  foreground?: string | undefined;
  /** OSC 11 response, as #RRGGBB. No response if omitted. */
  background?: string | undefined;
}

export function validateColours({ foreground, background }: TerminalColours) {
  for (const colour of [foreground, background]) {
    if (colour !== undefined && (typeof colour !== "string" || !/^#[a-f0-9]{6}$/i.test(colour))) {
      throw new RangeError("expected terminal colour #RRGGBB");
    }
  }
}

// Translate only well-defined SGR subparameters. Preserve ordinary
// parameters, and never flatten unknown colon groups into pen attributes.
function rendition(body: string): string {
  return body
    .split(";")
    .flatMap((part) => {
      if (!part.includes(":")) return [part];
      const underline = /^4:([0-5])$/.exec(part);
      if (underline) return [underline[1] === "0" ? "24" : "4"];
      const match = /^(38|48|58):(5:\d{1,3}|2::?\d{1,3}:\d{1,3}:\d{1,3})$/.exec(part);
      if (!match) return [];
      const params = part.split(":").filter(Boolean);
      return params.slice(2).every((n) => Number(n) <= 255) ? [params.join(";")] : [];
    })
    .join(";");
}

type State = "text" | "escape" | "charset" | "csi" | "discard" | "string" | "osc" | "osc-escape";

/**
 * Frame VT control sequences before handing them to the screen or the
 * attached terminals. The worker is the one terminal that answers the PTY.
 * Only the four OSC request characters and one overflow marker are retained and an incomplete CSI has a fixed bound.
 */
export class InteractiveStream {
  readonly #screen: RepaintScreen;
  readonly #vt: Stream;
  readonly #reply: ((response: string) => void) | undefined;
  readonly #colours: TerminalColours;
  #state: State = "text";
  #pending = "";

  constructor(
    screen: RepaintScreen,
    decGraphics: boolean,
    reply: ((response: string) => void) | undefined,
    { foreground, background }: TerminalColours,
  ) {
    this.#colours = { foreground, background };
    validateColours(this.#colours);
    this.#screen = screen;
    this.#vt = new Stream(screen, { decGraphics });
    this.#reply = reply;
  }

  reset() {
    this.#state = "text";
    this.#pending = "";
  }

  /** Return just what should be sent to live viewers. */
  feed(input: string): string {
    let output = "";
    let text = "";
    const flush = () => {
      if (!text) return;
      this.#vt.feed(text);
      output += text;
      text = "";
    };
    for (const ch of input) {
      if (this.#state === "osc-escape") {
        if (ch === "\\") {
          this.#finishOsc();
          continue;
        }
        // ESC begins a fresh sequence if it was not followed by ST.
        this.reset();
        this.#state = "escape";
      }
      if (ch === ESC && this.#state === "osc") {
        this.#state = "osc-escape";
        continue;
      }
      if (ch === ESC || ch === "\x18" || ch === "\x1a") {
        this.reset();
        if (ch === ESC) this.#state = "escape";
        continue;
      }
      if (this.#state === "osc") {
        if (ch === "\x9c" || ch === "\x07") this.#finishOsc();
        else if (this.#pending.length < 5) this.#pending += ch;
        continue;
      }
      if (ch === "\x9c") {
        this.reset();
        continue;
      }
      if (this.#state === "string") continue;
      if (ch === "\x9b") {
        this.#state = "csi";
        this.#pending = "";
        continue;
      }
      if (ch === "\x9d") {
        this.reset();
        this.#state = "osc";
        continue;
      }
      if ("\x90\x98\x9e\x9f".includes(ch)) {
        this.#state = "string";
        continue;
      }
      switch (this.#state) {
        case "text":
          text += ch;
          break;
        case "escape":
          this.#state = "text";
          if (ch === "[") this.#state = "csi";
          else if (ch === "]") this.#state = "osc";
          else if ("P^_X".includes(ch)) this.#state = "string";
          else if ("()%#".includes(ch)) {
            this.#pending = ch;
            this.#state = "charset";
          } else if ("c78DEHM=>".includes(ch)) text += ESC + ch;
          break;
        case "charset":
          text += ESC + this.#pending + ch;
          this.reset();
          break;
        case "discard":
        case "csi":
          if (ch >= "@" && ch <= "~") {
            const pending = this.#pending;
            const discard = this.#state === "discard";
            this.reset();
            if (!discard) {
              flush();
              output += this.#sequence(pending, ch);
            }
          } else if (ch >= " " && ch <= "?" && this.#pending.length < MAX_CSI) this.#pending += ch;
          else this.#state = "discard";
      }
    }
    flush();
    return output;
  }

  #finishOsc() {
    const request = this.#pending;
    this.reset();
    const colour =
      request === "10;?" ? this.#colours.foreground : request === "11;?" ? this.#colours.background : undefined;
    if (colour !== undefined) {
      const channels = [1, 3, 5].map((i) =>
        colour
          .slice(i, i + 2)
          .toLowerCase()
          .repeat(2),
      );
      this.#reply?.(ESC + "]" + request.slice(0, 3) + "rgb:" + channels.join("/") + ESC + "\\");
    }
  }

  #sequence(body: string, final: string): string {
    const value = body + final;
    if (value === "c" || value === "0c") this.#reply?.(`${CSI}?1;0c`);
    else if (value === "5n") this.#reply?.(`${CSI}0n`);
    else if (value === "6n" || value === "?6n") {
      const { cursor, cols } = this.#screen;
      const offset = this.#screen.originMode ? this.#screen.margins.top : 0;
      this.#reply?.(
        `${CSI}${body.startsWith("?") ? "?" : ""}${cursor.y - offset + 1};${Math.min(cursor.x + 1, cols)}R`,
      );
    } else if (value === "?u") {
      this.#reply?.(CSI + "?" + this.#screen.flags + "u");
    } else if (final === "p" && /^\?[0-9]{1,5}\$$/.test(body)) {
      const mode = Number(body.slice(1, -1));
      this.#reply?.(CSI + "?" + mode + ";" + this.#screen.modeStatus(mode) + "$y");
    } else if (final === "m" && body.includes(":") && /^[0-9;:]+$/.test(body)) {
      const normalized = rendition(body);
      if (!normalized) return "";
      this.#vt.feed(CSI + normalized + "m");
      return CSI + normalized + "m";
    } else if (final === "u") {
      return this.#screen.keyboard(body);
    } else if (final === "m" && body.startsWith(">")) {
      return this.#screen.modifyKeys(body);
    } else if (
      (/^[0-9;]*$/.test(body) && "ABCeEFDaHfGdJKXLM@Pmhlgr".includes(final)) ||
      (/^\?[0-9;]+$/.test(body) && "JKhl".includes(final))
    ) {
      const sequence = CSI + value;
      this.#vt.feed(sequence);
      return sequence;
    }
    return "";
  }
}
