//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { html } from "lit";
import { MAX_INPUT_HISTORY, QUICK_INSERT_CHIPS, SEND_KEYS_HELP } from "./send-keys.js";

const labels = ["Return", "Esc", "Ctrl+C", "Tab"];

/** In-memory only, confined to the current connection and input permission. */
export class SendKeysField {
  private history: string[] = [];
  private index = -1;
  private draft = "";

  constructor(private readonly field: () => HTMLInputElement | null) {}

  clear() {
    this.history = [];
    this.index = -1;
    this.draft = "";
    const input = this.field();
    if (input) input.value = "";
  }

  record(raw: string) {
    if (raw.length <= 4096 && !raw.startsWith(" ") && raw !== this.history[this.history.length - 1]) {
      this.history.push(raw);
      if (this.history.length > MAX_INPUT_HISTORY) this.history.shift();
    }
    this.index = -1;
    this.draft = "";
  }

  private insert(seq: string) {
    const input = this.field();
    if (!input) return;
    input.setRangeText(seq, input.selectionStart ?? input.value.length, input.selectionEnd ?? input.value.length, "end");
    input.focus();
  }

  private keydown(e: KeyboardEvent, send: () => void) {
    if (e.isComposing || e.defaultPrevented) return;
    if (e.key === "Enter") {
      e.preventDefault();
      send();
      return;
    }
    const input = this.field();
    if (!input || !this.history.length || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    if (e.key === "ArrowUp") {
      if (this.index === -1) {
        this.draft = input.value;
        this.index = this.history.length;
      }
      this.index = Math.max(0, this.index - 1);
    } else if (e.key === "ArrowDown" && this.index >= 0) {
      if (++this.index === this.history.length) this.index = -1;
    } else return;
    e.preventDefault();
    input.value = this.history[this.index] ?? this.draft;
  }

  render(visible: boolean, expanded: boolean, send: () => void) {
    return html`
      <div class="hijack-input-row ${visible ? "visible" : ""} ${expanded ? "expanded" : ""}" id="inputrow">
        <input class="hijack-input-field" id="inputfield" aria-label="Send keystrokes" autocapitalize="off" autocorrect="off"
          placeholder="Send text · add &#92;r for Return" aria-describedby="sendhelp"
          title=${`Escapes: ${SEND_KEYS_HELP}. Anything else is sent as typed.`}
          autocomplete="off" spellcheck="false"
          @keydown=${(e: KeyboardEvent) => this.keydown(e, send)}>
        <button class="hbtn" type="button" popovertarget="sendhelp" aria-label="Special key reference">?</button>
        <div id="sendhelp" class="send-help" popover>
          Send types the text exactly as entered. Add <strong>&#92;r</strong> to press Return in the terminal.
          <code>${SEND_KEYS_HELP}</code>
          Use Up and Down to recall up to 50 entries until you disconnect or lose input access.
          Start a line with a space to keep it out of history. The space is sent.
          <button type="button" class="hbtn" popovertarget="sendhelp" popovertargetaction="hide">Done</button>
        </div>
        <div class="hijack-input-chips" role="group" aria-label="Insert escape sequence">
          ${QUICK_INSERT_CHIPS.map((seq, index) => html`
            <button type="button" class="hbtn hijack-chip" data-seq=${seq}
              title=${`Insert ${seq}`} @click=${() => this.insert(seq)}>${labels[index]}</button>`)}
        </div>
        <button class="hijack-input-send" id="inputsend" @click=${send}>Send</button>
      </div>`;
  }
}
