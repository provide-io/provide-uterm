//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The sessions that are shared by a tunnel: the tokens of each, and the
 * invites nobody has used yet.
 *
 * The server keeps digests of the tokens. The tokens themselves are in the
 * answer that hands them out, and an invite's until it is used or expires.
 */

import { randomBytes } from "node:crypto";
import {
  consumeTunnelInvite,
  discardTunnelInvitesForSession,
  hashToken,
  type InviteStore,
  issueTunnelInvites,
  sweepExpiredTunnelInvites,
  type TunnelInvite,
  verifyToken,
} from "../tunnel/index.ts";
import { every } from "./background.ts";
import { type AppServices, perApp, type ServerFeature, settingsOf } from "./feature.ts";
import { UNKNOWN_CLIENT } from "./hijack-routes.ts";

/** How often what has expired is looked for, in seconds. */
const SWEEP_INTERVAL_S = 60;

/** The bytes behind a token, as many as the reference's `token_urlsafe(32)` has. */
const TOKEN_BYTES = 32;

/** Who holds which token: the program that shares, and the two links. */
export type TokenHolder = "worker" | "share" | "control";

/** `[tunnel]`, as the schema reads it. */
export interface TunnelSettings {
  token_ttl_s: number;
  cookie_secure: boolean;
  cookie_samesite: string;
  ip_binding: boolean;
}

/** One session that is shared. */
interface Tunnel {
  hashes: Readonly<Record<TokenHolder, string>>;
  /** Wall seconds, the last of which the tokens are still good for. */
  expiresAt: number;
  /** The only address that may use them, when they are bound to one. */
  issuedIp: string | null;
  type: string;
}

/** What is handed out once. */
export interface TunnelGrant {
  workerToken: string;
  shareInvite: string;
  controlInvite: string;
  expiresAt: number;
}

/** What opens a tunnel, and for whom. */
export interface TunnelRequest {
  type: string;
  ttlS: number;
  /** Who asks, by the address of their connection. */
  clientAddress: string | undefined;
}

const newToken = (): string => randomBytes(TOKEN_BYTES).toString("base64url");

export class Tunnels {
  readonly #settings: TunnelSettings;
  readonly #app: AppServices;
  readonly #tunnels = new Map<string, Tunnel>();
  readonly #invites: InviteStore = new Map();
  /** Told of a session whose tokens are not what they were. */
  readonly onChanged: ((sessionId: string) => void)[] = [];
  /** Whether the agent of a session is there that came with its token. Until something knows, none is. */
  hasAgent: (sessionId: string) => boolean = () => false;

  constructor(app: AppServices) {
    this.#app = app;
    this.#settings = settingsOf<TunnelSettings>(app, "tunnel");
  }

  /** Give a session new tokens. Whatever it had is worth nothing from here on, its invites included. */
  open(sessionId: string, { type, ttlS, clientAddress }: TunnelRequest): TunnelGrant {
    const now = this.#app.clock();
    const expiresAt = now + ttlS;
    const issuedIp = this.#settings.ip_binding ? (clientAddress ?? UNKNOWN_CLIENT) : null;
    const [worker, share, control] = [newToken(), newToken(), newToken()];
    discardTunnelInvitesForSession(this.#invites, sessionId);
    this.#tunnels.set(sessionId, {
      hashes: { worker: hashToken(worker), share: hashToken(share), control: hashToken(control) },
      expiresAt,
      issuedIp,
      type,
    });
    this.#tell(sessionId);
    const [shareInvite, controlInvite] = issueTunnelInvites(this.#invites, {
      sessionId,
      shareToken: share,
      controlToken: control,
      tunnelExpiresAt: expiresAt,
      issuedIp,
      now,
    });
    return { workerToken: worker, shareInvite, controlInvite, expiresAt };
  }

  /** Take a session's tokens and invites away, and say whether it had any. */
  end(sessionId: string): boolean {
    discardTunnelInvitesForSession(this.#invites, sessionId);
    const had = this.#tunnels.delete(sessionId);
    this.#tell(sessionId);
    return had;
  }

  #tell(sessionId: string): void {
    for (const told of this.onChanged) {
      told(sessionId);
    }
  }

  /** What is shared of a session, or nothing when it is no tunnel. */
  typeOf(sessionId: string): string | undefined {
    return this.#tunnels.get(sessionId)?.type;
  }

  /** When a session's tokens expire, or nothing when it has none. */
  expiryOf(sessionId: string): number | undefined {
    return this.#tunnels.get(sessionId)?.expiresAt;
  }

  /** Until when `token` is the one that `holder` has of a session, in wall seconds: long ago when it is not. */
  goodUntil(sessionId: string, holder: TokenHolder, token: string): number {
    const tunnel = this.#tunnels.get(sessionId);
    return tunnel !== undefined && verifyToken(token, tunnel.hashes[holder])
      ? tunnel.expiresAt
      : Number.NEGATIVE_INFINITY;
  }

  /** Whether an agent may come with `token` now. */
  admitsAgent(sessionId: string, token: string, clientAddress: string | undefined): boolean {
    return (
      this.holderOf(sessionId, token, clientAddress) === "worker" &&
      this.goodUntil(sessionId, "worker", token) > this.#app.clock()
    );
  }

  /** Whether `token` is still what the agent of a session runs its tunnel with. Not whether it has run out. */
  isAgents(sessionId: string, token: string): boolean {
    return this.goodUntil(sessionId, "worker", token) !== Number.NEGATIVE_INFINITY;
  }

  /** Which of a session's tokens `token` is, for one that comes from `clientAddress` now. */
  holderOf(sessionId: string, token: string, clientAddress: string | undefined): TokenHolder | undefined {
    const tunnel = this.#tunnels.get(sessionId);
    if (tunnel === undefined || token === "") {
      return undefined;
    }
    const { logger } = this.#app.hub;
    const about = { session_id: sessionId, source_ip: clientAddress ?? UNKNOWN_CLIENT };
    if (this.#app.clock() > tunnel.expiresAt) {
      logger.info(about, "tunnel_token_expired");
      return undefined;
    }
    if (tunnel.issuedIp !== null && tunnel.issuedIp !== about.source_ip) {
      logger.info(about, "tunnel_token_ip_mismatch");
      return undefined;
    }
    const holder = (["control", "share", "worker"] as const).find((one) => verifyToken(token, tunnel.hashes[one]));
    if (holder === undefined) {
      logger.info(about, "tunnel_token_validation_failed");
    }
    return holder;
  }

  /**
   * Use up an invite. What it opens is good now: an invite goes with the tokens it is for.
   */
  redeem(sessionId: string, invite: string): TunnelInvite | undefined {
    return consumeTunnelInvite(this.#invites, invite, sessionId, this.#app.clock());
  }

  /**
   * Forget what has expired, but not the tokens of a tunnel whose agent is there.
   *
   * It stays until its token is taken back, and that is seen by the token being gone.
   */
  sweep(): void {
    const now = this.#app.clock();
    sweepExpiredTunnelInvites(this.#invites, now);
    for (const [sessionId, { expiresAt }] of this.#tunnels) {
      if (now > expiresAt && !this.hasAgent(sessionId)) {
        this.#tunnels.delete(sessionId);
        this.#app.hub.logger.info({ session_id: sessionId, swept: true }, "tunnel_token_expired");
      }
    }
  }
}

/** The tunnels of an application. */
export const tunnelsOf = perApp((app) => new Tunnels(app));

export const TUNNEL_TOKENS: ServerFeature = {
  install(app) {
    const tunnels = tunnelsOf(app);
    app.shareEnds.push((sessionId) => tunnels.expiryOf(sessionId));
    // Or a session of that name made later would be shared by the old links.
    app.sessions.onRemoved.push((sessionId) => void tunnels.end(sessionId));
  },
  services: [every("tunnel_tokens", SWEEP_INTERVAL_S, async (app) => tunnelsOf(app).sweep())],
};
