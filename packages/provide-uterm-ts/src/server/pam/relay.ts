//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Passes logins on to another server: the events, and the terminal through a tunnel.
 *
 * Port of the relay half of `provide.uterm.server.pam_integration` and of
 * `provide.uterm.server.pam_tunnel`. The terminal is taken from the hub, as a
 * browser would take it, so the session itself keeps all of its output.
 */

import { ControlFrameDecoder, parseJson } from "../../control-channel/index.ts";
import {
  assertWebhookTargetAllowed,
  displayUrl,
  failureText,
  type OutboundWay,
  sendChecked,
} from "../../egress/index.ts";
import { connectAlongRoute } from "../../egress/send.ts";
import type { PamEvent } from "../../pty/index.ts";
import { anonymousPrincipal } from "../../serverauth/index.ts";
import { diagnosticCode } from "../../telemetry/error-code.ts";
import { CHANNEL_DATA, isEof } from "../../tunnel/index.ts";
import { connectTunnelSocket, TunnelClient } from "../../tunnelclient/index.ts";
import type { SessionHub } from "../session-hub.ts";
import { BrowserOutbox, SessionPace } from "../ws/browser-outbox.ts";
import { BrowserPeer } from "../ws/browser-peer.ts";
import { MAX_WS_MESSAGE_BYTES, WS_IDLE_TIMEOUT_S } from "../ws/connection.ts";

/** How long the other server may take to answer. */
const TIMEOUT_S = 5;

/** The size that the terminal over there opens with. */
const [COLS, ROWS] = [80, 24];

/** Clears a terminal, before a screen is drawn on it anew. */
const CLEAR = "\x1b[H\x1b[2J";

/** Where the other server is. */
export interface RelaySettings extends OutboundWay {
  url: string;
  token: string;
}

/** A tunnel that the other server made for a login. */
interface Tunnel {
  endpoint: string;
  token: string;
}

/** The other server. */
export class Relay {
  readonly #settings: RelaySettings;
  readonly #hub: SessionHub;

  constructor(settings: RelaySettings, hub: SessionHub) {
    this.#settings = settings;
    this.#hub = hub;
  }

  async #post(path: string, body: unknown, statusOnly: boolean): Promise<Uint8Array> {
    const { url, token, ...way } = this.#settings;
    const to = `${url.replace(/\/+$/, "")}${path}`;
    try {
      const answer = await sendChecked({
        ...way,
        url: to,
        method: "POST",
        timeoutS: TIMEOUT_S,
        body: JSON.stringify(body),
        headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
        statusOnly,
      });
      if (answer.status < 200 || answer.status >= 300) {
        throw new Error(`HTTP ${answer.status}`);
      }
      return answer.body;
    } catch (error) {
      throw new Error(`${displayUrl(to)}: ${failureText(error, to)}`);
    }
  }

  /** Tell it of a login, if it can be told. */
  async forward({ event, username, tty, pid, mode }: PamEvent): Promise<void> {
    const told = { event, username, tty, pid, ...(event === "open" && { mode }) };
    try {
      await this.#post("/api/pam-events", told, true);
    } catch (error) {
      this.#hub.logger.warn({ error: diagnosticCode(error) }, "pam_relay_forward_failed");
    }
  }

  async #tunnel(sessionId: string, displayName: string): Promise<Tunnel> {
    const asked = { session_id: sessionId, display_name: displayName, tunnel_type: "terminal" };
    const body = await this.#post("/api/tunnels", asked, false);
    // One that is none has none of the fields.
    const made = parseJson(Buffer.from(body).toString()) as Record<string, unknown> | null;
    const { ws_endpoint: endpoint, worker_token: token } = made ?? {};
    if (typeof endpoint !== "string" || typeof token !== "string") {
      throw new Error("the relay's answer names no tunnel");
    }
    return { endpoint, token };
  }

  /**
   * Show the terminal of a session over there, for as long as both last.
   *
   * @param writable Whether what is typed over there reaches the session.
   * @throws {Error} When there is no tunnel to be had.
   */
  async bridge(sessionId: string, displayName: string, writable: boolean): Promise<Bridge> {
    const { url: _url, token: _token, ...way } = this.#settings;
    const { endpoint, token } = await this.#tunnel(sessionId, displayName);
    const client = new TunnelClient({
      url: endpoint,
      token,
      connect: (url, headers) => connectRelayTunnel(url, headers, way),
    });
    try {
      await client.connect();
      await client.openTerminal(COLS, ROWS);
      return await Bridge.over(client, this.#hub, sessionId, writable);
    } catch (error) {
      await client.close();
      throw new Error(`${displayUrl(endpoint)}: ${failureText(error, endpoint)}`);
    }
  }
}

/**
 * The WebSocket of a tunnel at `endpoint`. The relay chose that, so where it
 * leads is judged as the relay itself is.
 */
export async function connectRelayTunnel(endpoint: string, headers: Record<string, string>, way: OutboundWay) {
  if (!/^wss?:\/\//.test(endpoint)) {
    throw new Error("the relay names no WebSocket");
  }
  const { egressProxyUrl, resolve, dial, ca, signal } = way;
  const route = await assertWebhookTargetAllowed(endpoint, { egressProxyUrl, resolve });
  const connection = await connectAlongRoute({ url: endpoint, route, timeoutS: TIMEOUT_S, dial, ca, signal });
  return connectTunnelSocket(endpoint, headers, signal ?? new AbortController().signal, connection);
}

/** The terminal of a session, joined to a tunnel. */
export class Bridge {
  readonly #client: TunnelClient;
  readonly #hub: SessionHub;
  readonly #sessionId: string;
  readonly #outbox: BrowserOutbox;
  readonly #peer: BrowserPeer;
  readonly #decoder = new TextDecoder("utf-8", { ignoreBOM: true });
  /** Whether the session tells its output, and not only its screen: a `pty` one does not. */
  #hasOutput = false;
  /** Whether the next screen is to be drawn even so: there was output before the bridge came, or some was dropped. */
  #isBehind = true;
  /** Settles when the bridge has ended. */
  #over: Promise<void> = Promise.resolve();

  private constructor(client: TunnelClient, hub: SessionHub, sessionId: string) {
    this.#client = client;
    this.#hub = hub;
    this.#sessionId = sessionId;
    const decoder = new ControlFrameDecoder({ maxControlPayloadBytes: MAX_WS_MESSAGE_BYTES });
    const connection = {
      receive: () => this.#typed(),
      deliver: async (payload: string) => {
        for (const chunk of decoder.feed(payload)) {
          await this.#show(chunk.kind === "data" ? this.#output(chunk.data) : this.#screenOf(chunk.control));
        }
      },
      close: () => void client.close(),
    };
    this.#outbox = new BrowserOutbox(connection, new SessionPace(), {
      idleS: WS_IDLE_TIMEOUT_S,
      lastScreen: async () => undefined,
      askForScreen: () => this.#askForScreen(),
      logger: hub.logger,
    });
    this.#peer = new BrowserPeer(this.#outbox, {
      principal: { ...anonymousPrincipal(), subject_id: `pam-relay:${sessionId}`, roles: new Set(["admin"]) },
    });
  }

  /** Join `client` to a session. */
  static async over(client: TunnelClient, hub: SessionHub, sessionId: string, writable: boolean): Promise<Bridge> {
    const bridge = new Bridge(client, hub, sessionId);
    const { resumeToken } = await hub.connections.registerBrowser(sessionId, bridge.#peer, "admin");
    // Nobody comes back with it: another tunnel is another one.
    await hub.resume.store.revoke(resumeToken as string);
    await bridge.#askForScreen();
    bridge.#over = bridge.#type(writable).finally(() => bridge.#leave());
    return bridge;
  }

  /** End it, and wait until it has. */
  async stop(): Promise<void> {
    await this.#client.close();
    await this.#over;
  }

  async #askForScreen(): Promise<void> {
    this.#isBehind = true;
    await this.#hub.presence.requestScreenFor(this.#sessionId, this.#peer);
  }

  async #show(text: string): Promise<void> {
    if (text !== "") {
      await this.#client.sendData(Buffer.from(text));
    }
  }

  #output(text: string): string {
    this.#hasOutput = true;
    return text;
  }

  /** What draws the screen in a frame, unless its output has. All other frames are for browsers. */
  #screenOf({ type, screen }: Record<string, unknown>): string {
    if (type !== "snapshot" || (this.#hasOutput && !this.#isBehind)) {
      return "";
    }
    this.#isBehind = false;
    return CLEAR + String(screen).replaceAll("\n", "\r\n");
  }

  /** What the next frame types, which may be nothing, or nothing at all when the tunnel has ended. */
  async #typed(): Promise<string | undefined> {
    try {
      const frame = await this.#client.recv();
      if (isEof(frame)) {
        return undefined;
      }
      return frame.channel === CHANNEL_DATA ? this.#decoder.decode(frame.payload, { stream: true }) : "";
    } catch {
      return undefined;
    }
  }

  /** Pass on what is typed over there until the tunnel ends. */
  async #type(writable: boolean): Promise<void> {
    const next = () => this.#outbox.receive(WS_IDLE_TIMEOUT_S);
    for (let data = await next(); data !== undefined; data = await next()) {
      if (writable && data !== "") {
        await this.#hub.sendWorker(this.#sessionId, { type: "input", data, ts: this.#hub.wallNow() });
      }
    }
    this.#hub.logger.info({ session_id: this.#sessionId }, "pam_tunnel_ended");
  }

  async #leave(): Promise<void> {
    const hub = this.#hub;
    await this.#client.close();
    await this.#outbox.stop();
    hub.connections.cleanupBrowserDisconnect(this.#sessionId, this.#peer, false);
    hub.store.dropBuffer(this.#peer);
    await hub.resume.release(this.#peer, false);
    await hub.pruneIfIdle(this.#sessionId);
  }
}
