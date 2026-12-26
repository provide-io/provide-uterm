//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Sending a webhook request along a checked route, and no other way.
 *
 * `fetch` is not used, and neither is an agent: both resolve the host again to
 * connect, and both can be told by the environment to use a proxy
 * (`NODE_USE_ENV_PROXY` with `HTTP_PROXY` and the like). Here the socket is
 * opened first, to an address the egress guard checked, and the request is
 * written to it. Everything else stays the URL's: the `Host` header, the TLS
 * server name, and the name the certificate has to carry.
 */

import { request as httpRequest, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { unescape as unquote } from "node:querystring";
import type { Duplex } from "node:stream";
import { dialFirst, dialTcp } from "./dial.ts";
import { cleanEgressHost, type EgressRoute, writtenHost } from "./egress.ts";
import { maskEgressProxyUrl } from "./proxy-url.ts";
import { secure } from "./tls.ts";

/** How much of an answer is read. One that goes on after that is none. */
export const MAX_ANSWER_BYTES = 1_048_576;

/** What to send, and how long it may take. */
export interface OutboundRequest {
  method: string;
  url: string;
  /** From the egress guard that checked the URL's host. */
  route: EgressRoute;
  body?: string | undefined;
  headers?: Readonly<Record<string, string>>;
  /** For each connection attempt, and for the whole of what follows one. */
  timeoutS: number;
  /** How a socket is opened. Straight to the address unless a test says otherwise. */
  dial?: ((address: string, port: number, timeoutS: number) => Promise<Duplex>) | undefined;
  /** Certificates to trust instead of the platform's. */
  ca?: string | undefined;
  /** Only the status is wanted: what else the answer says is not read, and may be of any length. */
  statusOnly?: boolean | undefined;
  /** To read no more than this many bytes, and to say in {@link OutboundAnswer.more} whether there are more. */
  readUpTo?: number | undefined;
  /** Ends it, wherever it has got to. */
  signal?: AbortSignal | undefined;
}

/** A webhook's request. */
export interface OutboundPost extends Omit<OutboundRequest, "method"> {
  body: string;
}

/** An answer, whatever its status. A redirect is one, and is not followed. */
export interface OutboundAnswer {
  status: number;
  headers: IncomingHttpHeaders;
  body: Buffer;
  /** Whether the body goes on after what was asked for. */
  more: boolean;
}

/** One end of a request: the endpoint's, or the proxy's. */
interface Peer {
  tls: boolean;
  /** The name a certificate has to carry: no brackets. */
  host: string;
  /** The same as a request writes it. */
  name: string;
  port: number;
  /** What a `Host` header says: the name, and the port where the URL has one. */
  authority: string;
  path: string;
  /** Basic credentials from the URL, if it carries any. */
  credentials: string | undefined;
}

/** Take a URL apart. It has passed the guard, so it parses and names a host. */
function peerOf(url: string): Peer {
  const parsed = new URL(url);
  const tls = parsed.protocol === "https:";
  const written = writtenHost(url);
  // An address stays spelled as it was, which a WHATWG parser would not leave it.
  const name = written.startsWith("[") ? written.toLowerCase() : parsed.hostname;
  const userinfo = `${unquote(parsed.username)}:${unquote(parsed.password)}`;
  return {
    tls,
    host: cleanEgressHost(name),
    name,
    port: Number(parsed.port) || (tls ? 443 : 80),
    authority: parsed.port === "" ? name : `${name}:${parsed.port}`,
    path: `${parsed.pathname}${parsed.search}`,
    credentials: userinfo === ":" ? undefined : `Basic ${Buffer.from(userinfo).toString("base64")}`,
  };
}

/** Have the proxy connect `connection` through to an endpoint. */
function tunnel(connection: Duplex, authority: string, headers: Record<string, string>, proxy: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const request = httpRequest({
      createConnection: () => connection,
      method: "CONNECT",
      path: authority,
      headers: { Host: authority, ...headers },
    });
    request.on("error", reject);
    request.once("connect", ({ statusCode }: IncomingMessage) => {
      if (Math.trunc((statusCode as number) / 100) === 2) {
        resolve();
      } else {
        reject(new Error(`the egress proxy ${maskEgressProxyUrl(proxy)} answered ${statusCode}`));
      }
    });
    request.end();
  });
}

/** Write one request to `connection` and read as much of the answer as is wanted. */
async function exchange(
  connection: Duplex,
  path: string,
  headers: Record<string, string>,
  { method, body, statusOnly = false, readUpTo }: OutboundRequest,
): Promise<OutboundAnswer> {
  const response = await new Promise<IncomingMessage>((resolve, reject) => {
    const request = httpRequest({ createConnection: () => connection, method, path, headers });
    request.on("error", reject);
    request.once("response", resolve);
    request.end(body);
  });
  const chunks: Buffer[] = [];
  let length = 0;
  const most = readUpTo ?? MAX_ANSWER_BYTES;
  for await (const chunk of statusOnly ? [] : response) {
    chunks.push(chunk as Buffer);
    length += (chunk as Buffer).length;
    if (length > most) {
      break;
    }
  }
  const more = length > most;
  if (more && readUpTo === undefined) {
    throw new Error(`the answer is longer than ${MAX_ANSWER_BYTES} bytes`);
  }
  return {
    status: response.statusCode as number,
    headers: response.headers,
    body: Buffer.concat(chunks).subarray(0, most),
    more,
  };
}

/** Send over an open connection to the route's address. */
async function sendOver(connection: Duplex, post: OutboundRequest, target: Peer, proxy: Peer | undefined) {
  const headers: Record<string, string> = {
    Host: target.authority,
    ...(post.body === undefined ? {} : { "Content-Length": String(Buffer.byteLength(post.body)) }),
    ...(target.credentials === undefined ? {} : { Authorization: target.credentials }),
    ...post.headers,
  };
  if (proxy === undefined) {
    const direct = target.tls ? await secure(connection, { host: target.host, ca: post.ca }) : connection;
    return exchange(direct, target.path, headers, post);
  }
  const toProxy = proxy.tls ? await secure(connection, { host: proxy.host, ca: post.ca }) : connection;
  const known: Record<string, string> =
    proxy.credentials === undefined ? {} : { "Proxy-Authorization": proxy.credentials };
  if (!target.tls) {
    const absolute = `http://${target.authority}${target.path}`;
    return exchange(toProxy, absolute, { ...headers, ...known }, post);
  }
  // End to end: the proxy carries the bytes and reads none of them.
  await tunnel(toProxy, `${target.name}:${target.port}`, known, post.route.proxy as string);
  return exchange(await secure(toProxy, { host: target.host, ca: post.ca }), target.path, headers, post);
}

/**
 * Send along the route, to the first of its addresses that accepts.
 *
 * Through the proxy when the route names one, and never around it.
 *
 * @throws When nothing accepts, the peer is not who it should be, the proxy
 *   refuses, the answer is too long, it takes too long, or `signal` ends it.
 */
export async function sendAlongRoute(post: OutboundRequest): Promise<OutboundAnswer> {
  const { route, timeoutS, dial = dialTcp, signal } = post;
  const target = peerOf(post.url);
  const proxy = route.proxy === undefined ? undefined : peerOf(route.proxy);
  const { port } = proxy ?? target;
  const connection = await dialFirst(route.addresses, (address) => dial(address, port, timeoutS));
  let timer: ReturnType<typeof setTimeout> | undefined;
  const broken = new Promise<never>((_resolve, reject) => {
    connection.on("error", reject);
    timer = setTimeout(() => reject(new Error("timed out waiting for an answer")), timeoutS * 1000);
  });
  const hangUp = () => connection.destroy(new Error("ended by its sender"));
  signal?.addEventListener("abort", hangUp);
  try {
    signal?.throwIfAborted();
    return await Promise.race([sendOver(connection, post, target, proxy), broken]);
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", hangUp);
    connection.destroy();
  }
}

/** POST along the route. */
export function postAlongRoute(post: OutboundPost): Promise<OutboundAnswer> {
  return sendAlongRoute({ ...post, method: "POST" });
}
