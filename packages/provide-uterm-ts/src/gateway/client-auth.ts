//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who an SSH client is, and whether it may connect.
 *
 * What `provide.uterm.transports.ssh` leaves to asyncssh.
 *
 * A client may ask "would you accept this key?" before it signs with it (RFC
 * 4252 section 7), and anybody holding a `.pub` file can ask. So an offered
 * key is evidence of nothing: it becomes the client's key only once the session
 * has been signed with it. `ssh2` hands the signature over unverified, unlike
 * asyncssh, so the check is made here.
 */

import type { AuthContext, PublicKeyAuthContext } from "ssh2";
import ssh2 from "ssh2";
import { validatePassword, validatePublicKey } from "./ssh-policy.ts";

const { utils } = ssh2;

/** A public key as `ssh2` reports one. */
export interface SshClientKey {
  /** The key type, such as `ssh-ed25519`. */
  algo: string;
  /** The key in SSH wire format. */
  data: Uint8Array;
}

/** What a client proved about itself: nothing, for one that signed nothing. */
export interface SshClient {
  /** The key the session was signed with. */
  key?: SshClientKey;
}

/** What decides whether a client gets in. */
export interface ClientAuthOptions {
  credentialsValidator?: ((user: string, password: string) => boolean) | undefined;
  publicKeyValidator?: ((user: string, key: unknown) => boolean) | undefined;
}

/** Whether a request carries a signature that the offered key made. */
function signatureVerifies(context: PublicKeyAuthContext): boolean {
  if (context.signature === undefined || context.blob === undefined) {
    return false;
  }
  const key = utils.parseKey(`${context.key.algo} ${context.key.data.toString("base64")}`);
  return !(key instanceof Error) && key.verify(context.blob, context.signature, context.hashAlgo) === true;
}

/** One connection's authentication. */
export class ClientAuthentication {
  readonly #options: ClientAuthOptions;
  #client: SshClient = {};

  constructor(options: ClientAuthOptions) {
    this.#options = options;
  }

  /** What the client has proved so far. */
  get client(): SshClient {
    return this.#client;
  }

  /**
   * Whether to accept one request.
   *
   * Accepting an unsigned key only invites the client to sign with it; `ssh2`
   * answers such a request without authenticating anybody.
   */
  accepts(context: AuthContext): boolean {
    const { credentialsValidator, publicKeyValidator } = this.#options;
    if (context.method === "none") {
      // How a client asks what there is. Let in here, it would never show its key.
      return false;
    }
    if (context.method === "password") {
      return validatePassword(context.username, context.password, credentialsValidator);
    }
    if (context.method !== "publickey") {
      // Any other method, as keyboard-interactive is, is accepted only where
      // nothing is being checked at all, which `assertAuthenticationConfigured`
      // has already confined to a loopback bind or an explicit opt-in.
      return credentialsValidator === undefined && publicKeyValidator === undefined;
    }
    if (!validatePublicKey(context.username, context.key, publicKeyValidator)) {
      return false;
    }
    if (context.signature !== undefined && !signatureVerifies(context)) {
      return false;
    }
    if (context.signature !== undefined) {
      this.#client = { key: context.key };
    }
    return true;
  }
}
