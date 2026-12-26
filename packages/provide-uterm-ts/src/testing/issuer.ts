//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Somebody who issues tokens and publishes the key they are signed with. */

import { generateKeyPairSync, sign } from "node:crypto";

type Fields = Record<string, unknown>;

export class Issuer {
  readonly #pair = generateKeyPairSync("ec", { namedCurve: "P-256" });

  /** The key as text. */
  readonly pem = this.#pair.publicKey.export({ type: "spki", format: "pem" }).toString();

  /** What is published: the key, under the name `kid`. */
  keySet(kid = "k1"): string {
    return JSON.stringify({ keys: [{ ...this.#pair.publicKey.export({ format: "jwk" }), kid, use: "sig" }] });
  }

  /** A token with these claims, which says it is signed with the key `kid`. */
  token(claims: Fields, kid: string | undefined = "k1"): string {
    const signed = [{ alg: "ES256", kid }, claims]
      .map((part) => Buffer.from(JSON.stringify(part)).toString("base64url"))
      .join(".");
    const key = { key: this.#pair.privateKey, dsaEncoding: "ieee-p1363" as const };
    return `${signed}.${sign("sha256", Buffer.from(signed), key).toString("base64url")}`;
  }
}
