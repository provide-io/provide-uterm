//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import {
  MAX_PAM_LINE,
  PAM_SOCKET_MODE,
  pamLineAcceptable,
  pamPeerAllowed,
  parsePamEvent,
  validateUsername,
} from "./index.ts";

interface RecordedEvent {
  event?: string;
  username?: string;
  tty?: string;
  pid?: number;
  mode?: string;
  capture_socket?: string | null;
}

interface LineCase {
  name: string;
  line: string;
  event: RecordedEvent | null;
}

interface PamGolden {
  max_line: number;
  socket_mode: number;
  lines: LineCase[];
}

const golden = loadGolden<PamGolden>("pamevent_golden.json");

/** The corpus writes lines as latin-1 text, which is byte-for-character. */
function bytes(text: string): Uint8Array {
  return Uint8Array.from([...text].map((character) => character.charCodeAt(0)));
}

describe("reading a PAM notification", () => {
  it.each(golden.lines)("$name", (record) => {
    const parsed = parsePamEvent(bytes(record.line));
    if (record.event === null) {
      expect(parsed).toBeUndefined();
      return;
    }
    expect(parsed).toEqual({
      event: record.event.event,
      username: record.event.username,
      tty: record.event.tty,
      pid: record.event.pid,
      mode: record.event.mode,
      captureSocket: record.event.capture_socket ?? undefined,
    });
  });

  it("takes the keys and the start of the process when it is told them", () => {
    const told = (more: string) => {
      const { sshAuthInfo, startTicks } = parsePamEvent(bytes(`{"event":"open","username":"ada",${more}}`)) ?? {};
      return [sshAuthInfo, startTicks];
    };
    expect(told('"ssh_auth_info":["publickey a b","",7,null,"x"],"start_ticks":88')).toEqual([
      ["publickey a b", "x"],
      88,
    ]);
    for (const none of [
      '"ssh_auth_info":[7,""],"start_ticks":0',
      '"ssh_auth_info":"x","start_ticks":"soon"',
      '"a":1',
    ]) {
      expect(told(none)).toEqual([undefined, undefined]);
    }
  });

  it("drops a line that is not JSON without ending the connection", () => {
    // One bad line from a confused sender must not end a listener that other
    // logins depend on.
    for (const line of ["", "open ada pts/3", '{"event":"open","username":']) {
      expect(parsePamEvent(bytes(line))).toBeUndefined();
    }
  });

  it("returns nothing for JSON that is not an object, as the reference now does", () => {
    // The reference used to call `.get` on a list, a string or a null and let
    // the exception end the connection; it now returns nothing for these, as
    // its docstring always claimed and as every other malformed line gets.
    for (const name of ["a JSON list rather than an object", "a JSON string rather than an object", "a JSON null"]) {
      const recorded = golden.lines.find((entry) => entry.name === name);
      expect(recorded?.event).toBeNull();
      expect(parsePamEvent(bytes(recorded?.line ?? ""))).toBeUndefined();
    }
  });

  it("knows only the two events it knows", () => {
    expect(parsePamEvent(bytes('{"event":"hijack","username":"ada"}'))).toBeUndefined();
    expect(parsePamEvent(bytes('{"event":1,"username":"ada"}'))).toBeUndefined();
    expect(parsePamEvent(bytes('{"username":"ada"}'))).toBeUndefined();
  });

  it("requires a username, because everything downstream is about one", () => {
    for (const line of ['{"event":"open"}', '{"event":"open","username":""}', '{"event":"open","username":null}']) {
      expect(parsePamEvent(bytes(line))).toBeUndefined();
    }
  });

  it("narrows the mode rather than trusting it", () => {
    // Only this exact word reaches the capture path; a sender cannot get
    // there by spelling it differently.
    expect(parsePamEvent(bytes('{"event":"open","username":"ada","mode":"capture"}'))?.mode).toBe("capture");
    for (const mode of ['"CAPTURE"', '"record"', "null", "1"]) {
      expect(parsePamEvent(bytes(`{"event":"open","username":"ada","mode":${mode}}`))?.mode).toBe("notify");
    }
  });

  it("takes a pid it can read and zero where it cannot", () => {
    // Advisory, so a bad one does not cost the event.
    expect(parsePamEvent(bytes('{"event":"open","username":"ada","pid":"4242"}'))?.pid).toBe(4242);
    for (const pid of ['"soon"', "null", "[1]", '"1.5"']) {
      expect(parsePamEvent(bytes(`{"event":"open","username":"ada","pid":${pid}}`))?.pid).toBe(0);
    }
  });

  it("takes a capture socket only when there is one", () => {
    expect(
      parsePamEvent(bytes('{"event":"open","username":"ada","capture_socket":"/run/c.sock"}'))?.captureSocket,
    ).toBe("/run/c.sock");
    for (const value of ['""', "null", "0", "false"]) {
      expect(
        parsePamEvent(bytes(`{"event":"open","username":"ada","capture_socket":${value}}`))?.captureSocket,
      ).toBeUndefined();
    }
  });

  it("does not vouch for the username it returns", () => {
    // A name with a null byte parses fine here and is refused before it
    // reaches an operating system, which is where that check belongs.
    const parsed = parsePamEvent(bytes('{"event":"open","username":"ada\\u0000root"}'));
    expect(parsed?.username).toBe("ada\u0000root");
    expect(() => validateUsername(parsed?.username as string)).toThrow("null byte");
  });

  it("reads a line that is not valid text rather than failing on it", () => {
    // A decoder that threw would make a malformed line indistinguishable from
    // a closed socket.
    const parsed = parsePamEvent(bytes('{"event":"open","username":"adÿa"}'));
    expect(parsed?.username).toBe("ad�a");
  });

  it("ignores a name nobody defined rather than refusing the line", () => {
    // Unlike a config section: a PAM module that learns a new field must not
    // break a listener that has not.
    expect(parsePamEvent(bytes('{"event":"open","username":"ada","colour":"green"}'))?.username).toBe("ada");
  });
});

describe("what a listener admits", () => {
  it("drops an oversized line without dropping the connection", () => {
    // A runaway sender is cut off at the line: the next one may be a real
    // login.
    expect(pamLineAcceptable(new Uint8Array(MAX_PAM_LINE))).toBe(true);
    expect(pamLineAcceptable(new Uint8Array(MAX_PAM_LINE + 1))).toBe(false);
    expect(MAX_PAM_LINE).toBe(golden.max_line);
  });

  it("allows a peer whose uid nobody can determine", () => {
    // The socket's 0600 mode is the baseline, and a platform without
    // SO_PEERCRED would otherwise have no working sessions at all.
    expect(pamPeerAllowed(undefined)).toBe(true);
    expect(pamPeerAllowed(undefined, [1000])).toBe(true);
  });

  it("allows any peer when no allowlist was set", () => {
    expect(pamPeerAllowed(1000)).toBe(true);
    expect(pamPeerAllowed(0)).toBe(true);
  });

  it("enforces an allowlist exactly when there is one", () => {
    expect(pamPeerAllowed(1000, [1000, 1001])).toBe(true);
    expect(pamPeerAllowed(1002, [1000, 1001])).toBe(false);
    expect(pamPeerAllowed(1000, [])).toBe(false);
  });

  it("creates the socket at the mode the reference creates it at", () => {
    expect(PAM_SOCKET_MODE).toBe(golden.socket_mode);
    expect(PAM_SOCKET_MODE).toBe(0o600);
  });
});
