//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { html } from "lit";

// Unlike PTYs, the built-in shell consumes a whole command per message.
// Match its own prompt and banner, never the session name alone.
export function isDemo(prompt: unknown, screen: unknown): boolean {
  return (prompt as { prompt_id?: string } | null)?.prompt_id === "shell_prompt" &&
    typeof screen === "string" && screen.includes("Built-in commands only.");
}

/** Transfer printable input to the native editor. Pasting never submits. */
export function editDemo(host: ParentNode, data: string): void {
  const input = host.querySelector<HTMLInputElement>(".ut-demo-input");
  if (!input || data.startsWith("\x1b")) return;
  input.focus();
  if (data === "\t") return;
  if (data === "\r") input.form?.requestSubmit();
  else if (data === "\x03") input.value = "";
  else if (data === "\x7f") input.value = Array.from(input.value).slice(0, -1).join("");
  else input.value += data.replace(/[\r\n\t]+/g, " ").replace(/\p{Cc}/gu, "");
}

export function demoInput(send: (text: string) => void) {
  return html`
    <form class="ut-demo" aria-label="Demo shell" @submit=${(event: SubmitEvent) => {
      event.preventDefault();
      const input = (event.currentTarget as HTMLFormElement).querySelector("input");
      if (!input?.value.trim()) return;
      send(input.value);
      input.value = "";
      input.focus();
    }}>
      <input type="text" class="ut-demo-input" aria-label="Demo command" placeholder="Type a message or /help"
        autocomplete="off" autocapitalize="off" spellcheck="false">
      <button type="submit">Send</button>
    </form>`;
}
