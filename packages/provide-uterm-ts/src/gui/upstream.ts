//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The console a graphical target describes, whichever protocol it speaks.
 *
 * Port of `make_vnc_upstream_factory` of the Python module
 * `provide.uterm.server.vnc_upstream`, and of `dialLitevirtTarget` of the Go
 * port, which has the protocol that Python lacks. Why there is none is for the
 * operator to know: whoever asked could otherwise probe the network with it.
 */

import type { Duplex } from "node:stream";
import { assertConnectorTargetAllowed, type Resolver } from "../egress/index.ts";
import {
  type GraphicalTarget,
  type InMemoryGraphicalTargetRegistry,
  PROTOCOL_LITEVIRT,
  PROTOCOL_RFB,
  parseLitevirtEndpoint,
  scopeForTenant,
} from "../graphical/index.ts";
import { ipAddress, isLoopback, pyStrip } from "../pycompat/index.ts";
import { type ConnectOptions, type ConsoleAddress, connectConsole } from "./connect.ts";
import { HTTP2_PROTOCOL, proxyVnc } from "./proxy-vnc.ts";
import { rfbDialOf } from "./rfb-dial.ts";

/** How long a litevirt host may take to accept a connection, to secure it, and to open the console. */
export const LITEVIRT_TIMEOUT_S = 15;

/** How the console is reached. */
export interface ConsoleDialOptions extends ConnectOptions {
  /** Refuse private and loopback addresses. Cloud metadata is refused either way. */
  blockPrivate: boolean;
  /** How its name is turned into addresses. The platform's unless a test says otherwise. */
  resolve?: Resolver | undefined;
}

/** A console that may be dialled. */
export interface ConsoleDial {
  host: string;
  /**
   * The addresses of its host, all of them checked.
   *
   * @throws When there is one that nothing may reach.
   */
  addresses(options: ConsoleDialOptions): Promise<readonly string[]>;
  /** Open a stream of RFB at the first of `addresses` that accepts. */
  open(addresses: readonly string[], options: ConnectOptions): Promise<Duplex>;
}

function checked(host: string, { blockPrivate, resolve }: ConsoleDialOptions): Promise<readonly string[]> {
  return assertConnectorTargetAllowed(host, { blockPrivate, ...(resolve === undefined ? {} : { resolve }) });
}

/** Whether `address` never leaves this machine. */
function isHere(address: string): boolean {
  const parsed = ipAddress(address);
  return parsed !== undefined && isLoopback(parsed);
}

function litevirtDialOf({ endpoint, config }: GraphicalTarget): ConsoleDial {
  const [host, port] = parseLitevirtEndpoint(endpoint);
  // No other spelling of it: this is what keeps a console off the network.
  const plain = config.insecure_no_tls === true;
  const to: ConsoleAddress = {
    host,
    port,
    tls: !plain,
    tlsInsecure: false,
    connectTimeoutS: LITEVIRT_TIMEOUT_S,
    protocol: HTTP2_PROTOCOL,
  };
  const call = {
    authority: `${host.includes(":") ? `[${host}]` : host}:${port}`,
    isSecure: to.tls,
    vmName: typeof config.vm_name === "string" ? config.vm_name : "",
    timeoutS: LITEVIRT_TIMEOUT_S,
  };
  return {
    host,
    async addresses(options) {
      const addresses = await checked(host, options);
      if (plain && !addresses.every(isHere)) {
        throw new Error("insecure_no_tls is only for a host that is this machine");
      }
      return addresses;
    },
    open: async (addresses, options) => proxyVnc(await connectConsole(addresses, to, options), call),
  };
}

/**
 * How the console of `target` is dialled, or nothing when it has none on the network.
 *
 * @throws When its endpoint names no host and port.
 */
export function consoleDialOf(target: GraphicalTarget): ConsoleDial | undefined {
  switch (target.protocol.trim().toLowerCase()) {
    case PROTOCOL_RFB: {
      const to = rfbDialOf(target);
      return {
        host: to.host,
        addresses: (options) => checked(to.host, options),
        open: (addresses, options) => connectConsole(addresses, to, options),
      };
    }
    case PROTOCOL_LITEVIRT:
      return litevirtDialOf(target);
    default:
      return undefined;
  }
}

/**
 * Connect to the console `targetId` of `tenantId`, for a person's browser.
 *
 * @throws When the tenant has no such target, when it has no console, when
 *   it is somewhere nothing may be reached, and when it does not answer.
 */
export async function dialConsole(
  targets: Pick<InMemoryGraphicalTargetRegistry, "get">,
  tenantId: string | null,
  targetId: string | null,
  options: ConsoleDialOptions,
): Promise<Duplex> {
  const scope = scopeForTenant(tenantId ?? "");
  // Another tenant's is as absent as one that never was.
  const target = scope && targets.get(scope, pyStrip(targetId ?? ""));
  if (!target) {
    throw new Error("the caller has no such target");
  }
  const dial = consoleDialOf(target);
  if (dial === undefined) {
    throw new Error(`the target is no console on the network: ${target.protocol}`);
  }
  return dial.open(await dial.addresses(options), options);
}
