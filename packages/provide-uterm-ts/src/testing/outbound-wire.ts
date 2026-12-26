//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Something at the other end of an outbound webhook request.
 *
 * Every address a request dials leads to one local server, which is an http
 * endpoint, an https one, or a proxy that tunnels to the https one, by port.
 */

import { createServer, type IncomingHttpHeaders, type RequestListener, type Server } from "node:http";
import { createServer as createSecureServer } from "node:https";
import { type AddressInfo, isIP, connect as netConnect, type Socket } from "node:net";
import type { Duplex } from "node:stream";
import type { TLSSocket } from "node:tls";
import { dialTcp } from "../egress/index.ts";
import { type IpAddress, ipAddress } from "../pycompat/index.ts";
import { certificateAddress, certificateName, selfSigned } from "./tls-cert.ts";

/** One request as it arrived. */
export interface Arrived {
  at: "endpoint" | "proxy";
  method: string;
  /** The request target: a path, an absolute URL, or an authority. */
  target: string;
  headers: IncomingHttpHeaders;
  body: string;
  /** The TLS server name; null without TLS, false when none was indicated. */
  serverName: string | false | null;
}

/** What the endpoint answers with. */
export type Answer = (arrived: Arrived) => {
  status?: number;
  headers?: Record<string, string>;
  body?: string | Uint8Array;
};

export class OutboundWire {
  readonly dialled: { address: string; port: number }[] = [];
  readonly arrived: Arrived[] = [];
  /** Addresses that refuse a connection. */
  readonly unreachable = new Set<string>();
  /** What the proxy says to a CONNECT. */
  tunnelStatus = 200;
  answer: Answer = () => ({});
  /** The port the proxy is at. Anything else is the endpoint. */
  proxyPort: number | undefined;
  proxyTls = false;
  /** Whether what the proxy tunnels to is the https endpoint, or the http one. */
  tunnelTls = true;
  readonly ca: string;
  readonly #servers: Record<"plain" | "tls" | "proxy" | "tlsProxy", Server>;
  readonly #sockets = new Set<Duplex>();
  #ports: Record<string, number> = {};

  /** @param names The names and addresses the certificate of every TLS server here carries. */
  constructor(names: readonly string[]) {
    const pair = selfSigned(
      ...names.map((name) =>
        isIP(name) === 0 ? certificateName(name) : certificateAddress((ipAddress(name) as IpAddress).packed),
      ),
    );
    this.ca = pair.cert;
    this.#servers = {
      plain: createServer(this.#listener("endpoint")),
      tls: createSecureServer(pair, this.#listener("endpoint")),
      proxy: createServer(this.#listener("proxy")),
      tlsProxy: createSecureServer(pair, this.#listener("proxy")),
    };
    for (const server of [this.#servers.proxy, this.#servers.tlsProxy]) {
      server.on("connect", (request, socket: Duplex) => {
        this.arrived.push({
          at: "proxy",
          method: "CONNECT",
          target: request.url as string,
          headers: request.headers,
          body: "",
          serverName: (request.socket as TLSSocket).servername ?? null,
        });
        this.#keep(socket);
        socket.write(`HTTP/1.1 ${this.tunnelStatus} said the proxy\r\n\r\n`);
        if (this.tunnelStatus < 300) {
          const through = netConnect({
            host: "127.0.0.1",
            port: this.#ports[this.tunnelTls ? "tls" : "plain"] as number,
          });
          this.#keep(through);
          socket.pipe(through).pipe(socket);
        }
      });
    }
  }

  async listen(): Promise<void> {
    for (const [name, server] of Object.entries(this.#servers)) {
      server.on("connection", (socket: Socket) => this.#keep(socket));
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
      this.#ports[name] = (server.address() as AddressInfo).port;
    }
  }

  async close(): Promise<void> {
    for (const socket of this.#sockets) {
      socket.destroy();
    }
    for (const server of Object.values(this.#servers)) {
      await new Promise((resolve) => server.close(resolve));
    }
  }

  /** Forget what happened, and behave. */
  reset(): void {
    this.dialled.length = 0;
    this.arrived.length = 0;
    this.unreachable.clear();
    this.tunnelStatus = 200;
    this.answer = () => ({});
    this.proxyPort = undefined;
    this.proxyTls = false;
    this.tunnelTls = true;
  }

  /** Opens a socket the way the sender is told to: whatever the address, here. */
  readonly dialler = (tls: boolean) => async (address: string, port: number, timeoutS: number) => {
    this.dialled.push({ address, port });
    if (this.unreachable.has(address)) {
      throw new Error(`refused by ${address}`);
    }
    const proxy = this.proxyTls ? "tlsProxy" : "proxy";
    const server = port === this.proxyPort ? proxy : tls ? "tls" : "plain";
    return dialTcp("127.0.0.1", this.#ports[server] as number, timeoutS);
  };

  #keep(socket: Duplex): void {
    this.#sockets.add(socket);
    // A client that hangs up is not this end's problem.
    socket.on("error", () => {});
  }

  #listener(at: "endpoint" | "proxy"): RequestListener {
    return async (request, response) => {
      const chunks: Buffer[] = [];
      for await (const chunk of request) {
        chunks.push(chunk as Buffer);
      }
      const arrived: Arrived = {
        at,
        method: request.method as string,
        target: request.url as string,
        headers: request.headers,
        body: Buffer.concat(chunks).toString(),
        serverName: (request.socket as TLSSocket).servername ?? null,
      };
      this.arrived.push(arrived);
      const { status = 200, headers = {}, body = "" } = this.answer(arrived);
      response.writeHead(status, headers).end(body);
    };
  }
}
