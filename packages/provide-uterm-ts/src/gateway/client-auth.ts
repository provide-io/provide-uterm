//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who an SSH client is, and whether it may connect.
 *
 * Port of the identity half of `provide.uterm.gateway._ssh_handler`.
 *
 * A client may ask "would you accept this key?" before it signs with it (RFC
 * 4252 section 7), and anybody holding a `.pub` file can ask. So an offered
 * key is evidence of nothing: it becomes the client's key, and what the
 * resolver says about it the client's identity, only once the session has been
 * signed with it. `ssh2` hands the signature over unverified, unlike asyncssh,
 * so the check is made here.
 */

import type { AuthContext, PublicKeyAuthContext } from "ssh2";
import ssh2 from "ssh2";
import { fingerprintFromOpensshBlob, type ResolvedIdentity, type SSHKeyResolver } from "../auth/index.ts";
import { validatePassword, validatePublicKey } from "./ssh-policy.ts";

const { utils } = ssh2;

/** A public key as `ssh2` reports one. */
export interface SshClientKey {
  /** The key type, such as `ssh-ed25519`. */
  algo: string;
  /** The key in SSH wire format. */
  data: Uint8Array;
}

/** What a client proved about itself. Both are absent for one that signed nothing. */
export interface SshClient {
  /** The key the session was signed with. */
  key?: SshClientKey;
  /** What the resolver said about that key, when it knew it. */
  identity?: ResolvedIdentity;
}

/** What decides whether a client gets in. */
export interface ClientAuthOptions {
  credentialsValidator?: ((user: string, password: string) => boolean) | undefined;
  publicKeyValidator?: ((user: string, key: unknown) => boolean) | undefined;
  /** Names the owner of a key. An unknown key is admitted without an identity. */
  keyResolver?: SSHKeyResolver | undefined;
  /** Let nobody in but the owner of a key that the resolver knows. */
  requireIdentity?: boolean | undefined;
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
  async accepts(context: AuthContext): Promise<boolean> {
    const { credentialsValidator, publicKeyValidator, requireIdentity = false } = this.#options;
    if (context.method === "none") {
      // How a client asks what there is. Let in here, it would never show its key.
      return false;
    }
    if (requireIdentity && context.method !== "publickey") {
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
    const client = await this.#ownerOf(context.username, context.key);
    if (requireIdentity && client.identity === undefined) {
      return false;
    }
    if (context.signature !== undefined) {
      this.#client = client;
    }
    return true;
  }

  /** The client this key stands for, once it has signed with it. */
  async #ownerOf(username: string, key: SshClientKey): Promise<SshClient> {
    const fingerprint = fingerprintFromOpensshBlob(`${key.algo} ${Buffer.from(key.data).toString("base64")}`);
    const resolved = await this.#options.keyResolver?.resolve(fingerprint, { pubkeyBlob: key.data, username });
    if (resolved === undefined) {
      return { key };
    }
    // The resolver decides the subject and the claims. The fingerprint is the
    // one the client signed with, whatever the resolver put there, so a
    // mistaken resolver cannot forward another key's.
    return { key, identity: { subject: resolved.subject, claims: resolved.claims, fingerprint } };
  }
}
