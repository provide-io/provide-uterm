//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A token this server will not act on, and PyJWT's name for the reason. */
export class JwtError extends Error {
  /** The reference's exception class name, e.g. `ExpiredSignatureError`. */
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "JwtError";
    this.code = code;
  }
}
