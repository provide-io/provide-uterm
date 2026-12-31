//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type ssh2 from "ssh2";

/**
 * Send optional startup hints without requiring a reply for each one.
 * ssh2 2.0 queues a single callback for the entire env object, including an
 * empty object. The test client needs zero or more independent requests
 * before the shell, including hints a server is free to ignore.
 */
export function requestShell(
  client: ssh2.Client,
  terminal: ssh2.PseudoTtyOptions | false,
  env: Record<string, string>,
  done: (error: Error | undefined, channel: ssh2.ClientChannel) => void,
): void {
  const entries = Object.entries(env);
  if (entries.length === 0) {
    client.shell(terminal, {}, done);
    return;
  }
  // This fixture owns the client for the duration of the shell request.
  const { _protocol: protocol } = client as unknown as {
    _protocol: {
      shell(id: number, reply: boolean): void;
      env(id: number, key: string, value: string, reply: boolean): void;
    };
  };
  const original = protocol.shell;
  protocol.shell = (id, reply) => {
    protocol.shell = original;
    for (const [key, value] of entries) protocol.env(id, key, value, false);
    original.call(protocol, id, reply);
  };
  client.shell(terminal, {}, (error, channel) => {
    protocol.shell = original;
    done(error, channel);
  });
}
