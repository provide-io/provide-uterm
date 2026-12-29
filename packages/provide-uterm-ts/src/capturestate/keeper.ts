//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Keeps the screen of one captured session as it changes. */

import { SettledScreens } from "../server/settled-screens.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import type { CaptureStateStore } from "./store.ts";

/** How often the screen of a session that never rests is written: each time a file is synced. */
export const SCREEN_SAVE_INTERVAL_S = 1;

/** What a captured session's connector carries over a restart, of itself or of the server. */
export interface KeepsScreen {
  /** Keep up to `lines` rows of scrollback, going on from `rows`, the newest kept so far. */
  keepScrollback(lines: number, rows: readonly string[]): void;
  /** The rows that scrolled off the top of the screen, oldest first. */
  scrollback(): string[];
  /** Start from a screen that this session has shown before. */
  restoreScreen(screen: string, cols: number, rows: number): void;
}

/** As much of a connector as is kept. */
export interface ScreenSource extends KeepsScreen {
  getSnapshot(): Promise<Readonly<Record<string, unknown>>>;
}

/**
 * What keeps the screen of a session whose `connector` has not started yet, if
 * the session is kept and it is one that can.
 */
export function keeperOf(
  store: CaptureStateStore | undefined,
  sessionId: string,
  connector: Partial<KeepsScreen> & Pick<ScreenSource, "getSnapshot">,
  logger?: Logger,
): ScreenKeeper | undefined {
  return store?.has(sessionId) && connector.keepScrollback !== undefined
    ? new ScreenKeeper(store, sessionId, connector as ScreenSource, { logger })
    : undefined;
}

/**
 * Port of `ScreenKeeper` in `provide.uterm.server.capture_state`.
 *
 * It takes a screen when a recording would, and asks nothing of the recording:
 * it runs without one, past its quota, and keeps the screen as it is.
 */
export class ScreenKeeper {
  readonly #store: CaptureStateStore;
  readonly #sessionId: string;
  readonly #connector: ScreenSource;
  readonly #screens: SettledScreens;
  readonly #logger: Logger;
  #writing: Promise<void> | undefined;

  constructor(
    store: CaptureStateStore,
    sessionId: string,
    connector: ScreenSource,
    options: { mono?: (() => number) | undefined; logger?: Logger | undefined } = {},
  ) {
    this.#store = store;
    this.#sessionId = sessionId;
    this.#connector = connector;
    this.#screens = new SettledScreens(SCREEN_SAVE_INTERVAL_S, options.mono ?? (() => performance.now() / 1000));
    this.#logger = options.logger ?? getLogger("provide.uterm.server.capture_state");
    const { scrollback, screen } = store.before(sessionId);
    connector.keepScrollback(store.scrollbackLines, scrollback);
    if (screen !== undefined) {
      connector.restoreScreen(screen.ansi, screen.cols, screen.rows);
      // To draw it again changes nothing worth writing.
      this.#screens.kept(screen.ansi);
    }
  }

  /** The connector is up. One that failed to start leaves the screen for the next. */
  started(): void {
    this.#store.restored(this.#sessionId);
  }

  noteOutput(): void {
    this.#screens.noteOutput();
  }

  /** Save the screen if one is due and it has changed. The disk is not waited for: the terminal goes on. */
  saveIfDue(): void {
    if (this.#writing === undefined && this.#screens.isDue()) {
      this.#writing = this.#save(false);
      this.#writing.finally(() => {
        this.#writing = undefined;
      });
    }
  }

  /** Save the last screen of a session that stops, before its connector goes. */
  async saveNow(): Promise<void> {
    // Or it could overwrite this one.
    await this.#writing;
    await this.#save(true);
  }

  async #save(isLast: boolean): Promise<void> {
    let shown: Readonly<Record<string, unknown>>;
    try {
      shown = await this.#connector.getSnapshot();
    } catch (error) {
      this.#screens.failed();
      // Its kind alone: what it says can quote what was on the screen.
      this.#logger.warn({ session_id: this.#sessionId, error: diagnosticCode(error) }, "capture_state_screen_failed");
      return;
    }
    const ansi = String(shown.screen);
    if (this.#screens.isKept(ansi) && !isLast) {
      return;
    }
    this.#screens.kept(ansi);
    const screen = {
      ansi,
      cols: Number(shown.cols),
      rows: Number(shown.rows),
      scrollback: this.#connector.scrollback(),
    };
    await this.#store.saveScreen(this.#sessionId, screen);
  }
}
