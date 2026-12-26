//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The connection profiles of a server, in a file of its own.
 *
 * Port of `FileProfileStore` of the Python module `provide.uterm.server.profiles`,
 * whose file this reads and writes. Nothing here waits between reading the file
 * and writing it, so no change is lost to another one.
 */

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { keepPrivate, replacePrivateFile } from "../file-io/index.ts";
import {
  applyProfileUpdate,
  type ConnectionProfile,
  coerceSection,
  findProfile,
  removeProfile,
  validateSection,
} from "../serverconfig/index.ts";

/** What was asked for is no profile. */
export class ProfileValidationError extends Error {}

/** What a profile has that does not say. */
const DEFAULTS = {
  tenant_id: null,
  host: null,
  port: null,
  username: null,
  tags: [],
  input_mode: "open",
  recording_enabled: false,
  visibility: "private",
};

/**
 * `given` as a profile.
 *
 * @throws {ProfileValidationError} When it is none, in the reference's words.
 */
export function profileFrom(given: Readonly<Record<string, unknown>>): ConnectionProfile {
  const document = { ...DEFAULTS, ...given };
  const wrong = validateSection("ConnectionProfile", document)[0];
  if (wrong !== undefined) {
    throw new ProfileValidationError(wrong.msg);
  }
  return coerceSection("ConnectionProfile", document) as unknown as ConnectionProfile;
}

/** Profiles in the file `profiles.json` of a directory, which the first of them creates. */
export class ProfileStore {
  readonly #path: string;
  readonly #now: () => number;

  constructor(directory: string, now: () => number) {
    this.#path = join(directory, "profiles.json");
    this.#now = now;
    // What a profile connects with may be a password.
    keepPrivate(this.#path);
  }

  /**
   * All of them, oldest first.
   *
   * @throws When the file holds something else.
   */
  all(): ConnectionProfile[] {
    let text: string;
    try {
      text = readFileSync(this.#path, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return [];
      }
      throw error;
    }
    try {
      // What a profile connects to is the one field without a default that may be none.
      return (JSON.parse(text) as Record<string, unknown>[]).map((one) =>
        profileFrom({ ...one, connector_type: one.connector_type ?? null }),
      );
    } catch (error) {
      throw new Error(`Profiles store is corrupt at ${this.#path}`, { cause: error });
    }
  }

  get(profileId: string): ConnectionProfile | undefined {
    return findProfile(this.all(), profileId);
  }

  add(profile: ConnectionProfile): ConnectionProfile {
    this.#write([...this.all(), profile]);
    return profile;
  }

  /**
   * Change what may change of `profile`, which is one of these.
   *
   * @throws {ProfileValidationError} When it would be none any more.
   */
  update(profile: ConnectionProfile, updates: Readonly<Record<string, unknown>>): ConnectionProfile {
    const changed = profileFrom({ ...applyProfileUpdate(profile, updates, this.#now()) });
    this.#write(this.all().map((one) => (one.profile_id === profile.profile_id ? changed : one)));
    return changed;
  }

  remove(profileId: string): void {
    this.#write(removeProfile(this.all(), profileId).profiles);
  }

  #write(profiles: readonly ConnectionProfile[]): void {
    replacePrivateFile(this.#path, JSON.stringify(profiles, null, 2));
  }
}
