//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The connector abstraction a hosted session runs on.
 *
 * Port of the Python module `provide.uterm.server.connectors.base`.
 */

/** A worker-protocol message. */
export type WorkerMessage = Record<string, unknown>;

/** A start that no later attempt can bring about: what the session asks for is refused, not down. */
export class ConnectorRefusedError extends Error {}

/** The upstream a hosted session is attached to. */
export interface SessionConnector {
  /** Start the upstream session. */
  start(): Promise<void>;
  /** Stop it. */
  stop(): Promise<void>;
  /** Whether it is live. */
  isConnected(): boolean;
  /** Any messages the upstream produced on its own. */
  pollMessages(): Promise<WorkerMessage[]>;
  /** Process user input. */
  handleInput(data: string): Promise<WorkerMessage[]>;
  /** Process a control action. */
  handleControl(action: string): Promise<WorkerMessage[]>;
  /** The current screen, as a snapshot message. */
  getSnapshot(): Promise<WorkerMessage>;
  /** A human-readable description of the session's state. */
  getAnalysis(): Promise<string>;
  /** Change the input mode. */
  setMode(mode: string): Promise<WorkerMessage[]>;
  /** Reset the visible state. */
  clear(): Promise<WorkerMessage[]>;
  /**
   * Take new settings, whole, while it runs.
   *
   * @returns Whether it now runs with them. Without this, or when not, they
   *   wait for the next start.
   * @throws {Error} On settings it cannot use, and then it has taken none.
   */
  reconfigure?(config: Readonly<Record<string, unknown>>): boolean;
}

/** How long a session whose write failed is still read for what the other end said last. */
export const LAST_OUTPUT_MS = 2000;

/**
 * What the other end had still said when a write found it gone.
 *
 * Nobody polls a session that has ended, so this reads until the reading ends
 * too; one that stays silent without ending is given up.
 */
export async function lastOutput(connector: SessionConnector): Promise<WorkerMessage[]> {
  const said: WorkerMessage[] = [];
  const giveUpAt = performance.now() + LAST_OUTPUT_MS;
  while (connector.isConnected() && performance.now() < giveUpAt) {
    said.push(...(await connector.pollMessages()));
  }
  return said;
}
