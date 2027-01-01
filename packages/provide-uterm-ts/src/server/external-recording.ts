//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { WorkerSocket } from "../hub/index.ts";
import type { SessionHub } from "./session-hub.ts";
import type { SessionRecording } from "./session-recording.ts";
import type { SessionRegistry } from "./session-registry.ts";

/** Use the configured store and redaction path, serializing replacements with
 * the previous socket's final write. Never retain a raw ANSI repaint. */
export class ExternalRecording {
  readonly #active = new Map<string, SessionRecording>();
  readonly #writes = new Map<string, Promise<void>>();
  readonly #hub: SessionHub;
  readonly #sessions: SessionRegistry;
  readonly #for: (id: string) => SessionRecording;
  constructor(hub: SessionHub, sessions: SessionRegistry, recordingFor: (id: string) => SessionRecording) {
    this.#hub = hub;
    this.#sessions = sessions;
    this.#for = recordingFor;
  }
  async #write(id: string, action: () => Promise<void>) {
    const previous = this.#writes.get(id) ?? Promise.resolve();
    const next = previous.then(action).catch(() => {
      this.#hub.logger.warn({ session_id: id }, "external_recording_failed");
      this.#hub.store.metric("external_recording_failed_total");
    });
    this.#writes.set(id, next);
    await next;
    if (this.#writes.get(id) === next) this.#writes.delete(id);
  }
  async output(id: string, socket: WorkerSocket, frame: Record<string, unknown>) {
    if (this.#sessions.definition(id)?.connector_type !== "external") return;
    const life = this.#sessions.life(id);
    await this.#write(id, async () => {
      if (this.#sessions.life(id) !== life || this.#hub.registry.get(id)?.workerWs !== socket) return;
      if (!this.#sessions.status(id)?.recording_enabled) {
        await this.#close(id);
        return;
      }
      let recording = this.#active.get(id);
      if (!recording) {
        recording = this.#for(id);
        await recording.start(true);
        this.#active.set(id, recording);
      }
      if (frame.type === "term") {
        await recording.logOutbound(frame);
        await recording.logEvent("term", { data: frame.data });
      } else {
        const { ansi_repaint: _repaint, ...snapshot } = frame;
        await recording.logOutbound(snapshot);
      }
    });
  }
  async #close(id: string) {
    const recording = this.#active.get(id);
    this.#active.delete(id);
    await recording?.stop();
  }
  async end(id: string, socket?: WorkerSocket) {
    if (!this.#active.has(id) && !this.#writes.has(id)) return;
    await this.#write(id, async () => {
      const current = this.#hub.registry.get(id)?.workerWs;
      if (!socket || !current || current === socket) await this.#close(id);
    });
  }
  async closeAll() {
    await Promise.all([...new Set([...this.#active.keys(), ...this.#writes.keys()])].map((id) => this.end(id)));
  }
}
