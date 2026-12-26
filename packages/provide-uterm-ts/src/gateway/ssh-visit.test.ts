//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What somebody sees who came in through an SSH gateway. */

import { getEventListeners } from "node:events";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ColorMode } from "../colors/index.ts";
import { encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import {
  NoAnswerError,
  NoSshLoginError,
  NotLetInError,
  NotOpenedError,
  type Person,
  type SocketEnd,
  type TerminalSocket,
} from "./server-client.ts";
import {
  CANNOT_ASK,
  LOST,
  MAX_RECONNECTS,
  NO_SESSIONS,
  NO_SSH_LOGIN,
  NOT_LET_IN,
  NOT_OPENED,
  VISIT_TIMES,
  VisitorLeftError,
  type VisitorTerminal,
  visit,
} from "./ssh-visit.ts";

const logged = vi.hoisted(() => vi.fn());
vi.mock("../telemetry/index.ts", async (original) => ({
  ...(await original<typeof import("../telemetry/index.ts")>()),
  getLogger: (name: string) => ({ info: (...line: unknown[]) => logged(name, ...line) }),
}));

afterEach(() => {
  vi.useRealTimers();
  logged.mockClear();
});

const VISITOR = { fingerprint: `SHA256:${"A".repeat(43)}`, address: "192.0.2.7" };
const SESSIONS = [
  { sessionId: "build", displayName: "Build machine" },
  { sessionId: "logs", displayName: "logs" },
];
const ALICE: Person = { subject: "alice", role: "operator", sessions: SESSIONS };
const GREETING = "Signed in as alice (operator)\r\n";
const LIST = "The sessions you may open:\r\n   1  Build machine  (build)\r\n   2  logs\r\n";
const ASKED = "Number, or q to leave: ";
const PAINTED = "\r\n\r\n\r\n\x1b[!p\x1b[2J\x1b[H";

const tick = () => new Promise<void>((resolve) => setImmediate(resolve));

/** Types each piece in turn, and then goes, unless they stay. */
class Terminal implements VisitorTerminal {
  readonly rows = 3;
  readonly colorMode: ColorMode;
  readonly leaving = new AbortController();
  readonly gone = this.leaving.signal;
  readonly typed: Uint8Array[];
  readonly #stays: boolean;
  shown = Buffer.alloc(0);

  constructor(typed: (string | Uint8Array)[] = [], stays = true, colorMode: ColorMode = "passthrough") {
    this.typed = typed.map((piece) => Buffer.from(piece as string));
    this.#stays = stays;
    this.colorMode = colorMode;
  }

  async read(): Promise<Uint8Array | undefined> {
    await tick();
    const piece = this.typed.shift();
    return piece === undefined && this.#stays ? new Promise(() => undefined) : piece;
  }

  async write(data: Uint8Array): Promise<void> {
    await tick();
    this.shown = Buffer.concat([this.shown, data]);
  }

  get text(): string {
    return this.shown.toString("utf8");
  }
}

/** Types what a test says, when it says it. It is asked for one piece after the other. */
class Typist extends Terminal {
  #typing: ((piece: Uint8Array) => void) | undefined;

  override async read(): Promise<Uint8Array | undefined> {
    if (this.#typing !== undefined) {
      throw new Error("asked again before it has answered");
    }
    return new Promise((resolve) => {
      this.#typing = resolve;
    });
  }

  async type(piece: string): Promise<void> {
    await vi.waitFor(() => expect(this.#typing).toBeDefined());
    const typing = this.#typing;
    this.#typing = undefined;
    typing?.(Buffer.from(piece));
    await tick();
  }
}

interface Said {
  /** What the server waits for before it closes. */
  hears?: string;
  code?: number;
  reason?: string;
}

/** Says `messages`, waits until `hears` was typed, and closes. */
class Socket implements TerminalSocket {
  readonly messages: AsyncIterable<string>;
  readonly ended: Promise<SocketEnd>;
  readonly sent: string[] = [];
  heard = "";
  closed = 0;
  isDeaf = false;
  #news: () => void = () => undefined;

  constructor(messages: string[] = [], { hears = "", code = 1000, reason = "" }: Said = {}) {
    let end: (how: SocketEnd) => void;
    this.ended = new Promise((resolve) => {
      end = resolve;
    });
    const say = async function* (this: Socket) {
      yield* messages;
      while (!this.heard.includes(hears)) {
        await new Promise<void>((resolve) => {
          this.#news = resolve;
        });
      }
      end({ code, reason });
    };
    this.messages = { [Symbol.asyncIterator]: () => say.call(this) };
  }

  async send(text: string): Promise<void> {
    if (this.isDeaf) {
      throw new Error("closed");
    }
    this.sent.push(text);
    this.heard += text;
    this.#news();
  }

  async close(): Promise<void> {
    this.closed += 1;
  }
}

/** Opens each socket in turn, or fails as it says. */
function serverWith(sockets: (Socket | Error)[] = [], person: Person | Error = ALICE) {
  const opened: string[] = [];
  return {
    opened,
    person: async (visitor: unknown) => {
      expect(visitor).toBe(VISITOR);
      if (person instanceof Error) {
        throw person;
      }
      return person;
    },
    terminal: async (visitor: unknown, sessionId: string) => {
      expect(visitor).toBe(VISITOR);
      opened.push(sessionId);
      const socket = sockets.shift();
      if (socket instanceof Error || socket === undefined) {
        throw socket;
      }
      return socket;
    },
  };
}

const TIMES = { ...VISIT_TIMES, reconnectDelayMs: 5 };

async function visited(terminal: Terminal, server: ReturnType<typeof serverWith>, wanted = "build", times = TIMES) {
  const status = await visit(terminal, server, VISITOR, wanted, times);
  return { status, text: terminal.text, opened: server.opened };
}

describe("who comes in", () => {
  it.each([
    [new NoAnswerError(), CANNOT_ASK],
    [new NoSshLoginError(), NO_SSH_LOGIN],
    [new NotLetInError(), NOT_LET_IN],
    [{ ...ALICE, sessions: [] }, `${GREETING}${NO_SESSIONS}`],
    [
      { subject: "al\x1b[31mice\u202e", role: "op\x07erator", sessions: [] },
      `Signed in as al[31mice (operator)\r\n${NO_SESSIONS}`,
    ],
  ])("and may open nothing is told so: %j", async (person, said) => {
    const { status, text } = await visited(new Terminal(), serverWith([], person));
    expect([status, text]).toEqual([1, `${said}\r\n`]);
  });

  it("is at once in the session that is their user name", async () => {
    const { status, text, opened } = await visited(new Terminal(), serverWith([new Socket()]), "logs");
    expect([status, text, opened]).toEqual([0, GREETING, ["logs"]]);
  });

  it.each(["alice", "secret", "", "BUILD", "Build machine"])(
    "sees the sessions under any other: %s",
    async (wanted) => {
      // The same for a session that is not there and for one they may not open.
      const { status, text, opened } = await visited(new Terminal(["2\r"]), serverWith([new Socket()]), wanted);
      expect([status, text, opened]).toEqual([0, `${GREETING}${LIST}${ASKED}2\r\n`, ["logs"]]);
    },
  );

  it("sees names that act on no terminal", async () => {
    const sessions = [
      { sessionId: "a", displayName: "evil\x1b[2J\r\n9  fake" },
      { sessionId: "\u202eb", displayName: "b" },
    ];
    const { text } = await visited(new Terminal(["q\r"]), serverWith([], { ...ALICE, sessions }), "");
    expect(text).toContain("\r\n   1  evil[2J9  fake  (a)\r\n   2  b\r\nNumber");
  });

  it.each<[string[], string, string[]]>([
    [["1\r"], "1\r\n", ["build"]],
    [["1\n"], "1\r\n", ["build"]],
    [["1", "\r\n"], "1\r\n", ["build"]],
    [["3\r", "2\r"], `3\r\n${ASKED}2\r\n`, ["logs"]],
    [["0\r2\r"], `0\r\n${ASKED}2\r\n`, ["logs"]],
    [["\r2\r"], `\r\n${ASKED}2\r\n`, ["logs"]],
    [["x-/:1y\r"], "1\r\n", ["build"]],
    [["\x7f12\x7f\x08\x082\r"], "12\b \b\b \b2\r\n", ["logs"]],
    // An arrow or a function key has digits in it.
    [["\x1b[3~", "\x1b[1;5C", "2\r"], "2\r\n", ["logs"]],
    [["12345678\r", "1\r"], `123456\r\n${ASKED}1\r\n`, ["build"]],
    [["q\r"], "q\r\n", []],
    [["q1q\r"], "q\r\n", []],
    [["1q\r"], "1\r\n", ["build"]],
    [["q\x7f1q\r"], "q\b \b1\r\n", ["build"]],
    [["1\x03"], "1\r\n", []],
    [["\x04"], "\r\n", []],
    [["1"], "1", []],
    [[], "", []],
  ])("chooses a session by its number: %j", async (typed, echo, expected) => {
    const { status, text, opened } = await visited(new Terminal(typed, false), serverWith([new Socket()]), "");
    expect([status, text, opened]).toEqual([0, `${GREETING}${LIST}${ASKED}${echo}`, expected]);
  });

  it.each(["\x03", "\x04"])("may leave instead: %j", async (key) => {
    const { status, text } = await visited(new Terminal([key, "1\r"]), serverWith([new Socket()]), "");
    expect([status, text]).toEqual([0, `${GREETING}${LIST}${ASKED}\r\n`]);
  });

  it("leaves nothing behind", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const terminal = new Terminal(["1\r"]);
    expect((await visited(terminal, serverWith([new Socket()]), "")).status).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
    expect(getEventListeners(terminal.gone, "abort")).toEqual([]);
  });

  it("and does not choose is not waited for", async () => {
    const { status, text } = await visited(new Terminal(["1"]), serverWith(), "", { ...TIMES, choiceMs: 50 });
    expect(status).toBe(0);
    expect(text.endsWith(`${ASKED}1\r\n`)).toBe(true);
  });

  it.each([
    ["1\rls\r", "ls\r"],
    ["1\r\nls\n", "ls\n"],
    ["1\nls\n", "ls\n"],
    ["1\n\nls", "\nls"],
  ])("types into the session what comes after the choice: %j", async (typed, rest) => {
    const socket = new Socket([], { hears: rest });
    expect((await visited(new Terminal([typed]), serverWith([socket]), "")).status).toBe(0);
    expect(socket.heard).toBe(rest);
  });
});

describe("a session", () => {
  it("is text in UTF-8 both ways, however it is cut", async () => {
    const typed = Buffer.from("\ufeffé€😀");
    const socket = new Socket(["grüße ", encodeTerminalData("\x10\x02 😀")], { hears: "é€😀" });
    const pieces = [
      typed.subarray(0, 1),
      typed.subarray(1, 4),
      typed.subarray(4, 7),
      typed.subarray(7, 10),
      typed.subarray(10),
    ];
    const { status, text } = await visited(new Terminal(pieces), serverWith([socket]));
    expect([status, text, socket.heard]).toEqual([0, `${GREETING}grüße \x10\x02 😀`, "\ufeffé€😀"]);
    expect(socket.closed).toBe(1);
  });

  it("gets a paste in pieces, and nothing that is typed as a frame", async () => {
    const typed = `\x10\x02${"a".repeat(4093)}😀b`;
    const socket = new Socket([], { hears: "b" });
    await visited(new Terminal([typed]), serverWith([socket]));
    expect(socket.sent).toEqual([encodeTerminalData(typed.slice(0, -1)), "b"]);
  });

  it.each<[Record<string, unknown>, string]>([
    [{ type: "term", data: "x" }, "x"],
    [{ type: "term", data: 5 }, ""],
    [{ type: "term" }, ""],
    [{ type: "hello", role: "operator" }, ""],
    [{ type: "redirect", path: "/ws/browser/other/term" }, ""],
    [{ type: "approval_pending", command: "rm" }, "\r\n[uterm] What you typed waits for an approval.\r\n"],
    [{ type: "worker_disconnected" }, "\r\n[uterm] The session is offline.\r\n"],
    [{ type: "error", message: "rate_\x1b[2Jlimited" }, "\r\n[uterm] Error: rate_[2Jlimited\r\n"],
    [{ type: "error" }, "\r\n[uterm] Error: \r\n"],
    // What was written before moves up, instead of being erased.
    [{ type: "snapshot", screen: "a\nb\nc" }, `${PAINTED}a\r\nb\r\nc`],
    [{ type: "snapshot" }, PAINTED],
    [{ type: "snapshot", screen: "a", cursor: { x: 4, y: 0 } }, `${PAINTED}a\x1b[1;5H`],
    [{ type: "snapshot", screen: "\x1b[1ma", cursor: { x: 4, y: 0 } }, `${PAINTED}\x1b[1ma`],
    ...[null, [1, 2], { x: 1 }, { y: 1 }, { x: -1, y: 0 }, { x: 0, y: -1 }, { x: true, y: 1 }].map(
      (cursor): [Record<string, unknown>, string] => [{ type: "snapshot", screen: "a", cursor }, `${PAINTED}a`],
    ),
  ])("shows of a frame what there is to see: %j", async (frame, shown) => {
    const { text } = await visited(new Terminal(), serverWith([new Socket([encodeControlFrame(frame)])]));
    expect(text).toBe(GREETING + shown);
  });

  it("moves up what was there before the first screen alone", async () => {
    const frame = encodeControlFrame({ type: "snapshot", screen: "a" });
    const { text } = await visited(new Terminal(), serverWith([new Socket([frame, frame])]));
    expect(text).toBe(`${GREETING}${PAINTED}a\x1b[!p\x1b[2J\x1b[Ha`);
  });

  it("has only colours that the terminal has", async () => {
    const terminal = new Terminal([], true, "256");
    const { text } = await visited(terminal, serverWith([new Socket(["\x1b[38;2;255;0;0mx"])]));
    expect(text).toBe(`${GREETING}\x1b[38;5;196mx`);
  });

  it("shows a question mark for a letter that has no bytes", async () => {
    const frame = String.raw`{"type":"term","data":"a\ud800b"}`;
    const message = `\x10\x02${frame.length.toString(16).padStart(8, "0")}:${frame}`;
    expect((await visited(new Terminal(), serverWith([new Socket([message])]))).text).toBe(`${GREETING}a?b`);
  });

  it("is left by whoever types no more, and by whoever is cut off", async () => {
    const socket = () => new Socket([], { hears: "more" });
    const left = [socket(), socket(), socket()] as const;
    expect((await visited(new Terminal(["x"], false), serverWith([left[0]]))).status).toBe(0);
    const terminal = new Terminal();
    const visiting = visited(terminal, serverWith([left[1]]));
    await tick();
    await tick();
    terminal.leaving.abort();
    expect((await visiting).status).toBe(0);
    const early = new Terminal();
    early.leaving.abort();
    expect((await visited(early, serverWith([left[2]]))).status).toBe(0);
    expect(left.map(({ closed }) => closed)).toEqual([1, 1, 1]);
  });

  it("is shown to its end, though it hears nothing any more", async () => {
    const socket = new Socket(["one ", "two ", "bye"]);
    socket.isDeaf = true;
    const { status, text } = await visited(new Terminal(["x"]), serverWith([socket]));
    expect([status, text]).toEqual([0, `${GREETING}one two bye`]);
  });

  it("hides no fault of this side", async () => {
    class Broken extends Terminal {
      override async write(data: Uint8Array): Promise<void> {
        if (Buffer.from(data).toString() === "boom") {
          throw new Error("broken");
        }
        await super.write(data);
      }
    }
    const socket = new Socket(["boom"], { hears: "never" });
    await expect(visited(new Broken(), serverWith([socket]))).rejects.toThrow("broken");
    expect(socket.closed).toBe(1);
    await expect(visited(new Terminal(), serverWith([new Error("a fault")]))).rejects.toThrow("a fault");
    const odd = new Socket([5 as unknown as string]);
    await expect(visited(new Terminal(), serverWith([odd]))).rejects.toThrow(TypeError);
  });

  it("is over for whoever goes while something is shown", async () => {
    class Leaving extends Terminal {
      override async write(): Promise<void> {
        throw new VisitorLeftError();
      }
    }
    expect((await visited(new Leaving(), serverWith([new Socket()]))).status).toBe(0);
  });
});

describe("when a connection ends", () => {
  it("because of the key, it is over, and the reason is shown", async () => {
    const socket = new Socket([], { code: 4403, reason: "this SSH key\x1b was removed" });
    const { status, text } = await visited(new Terminal(), serverWith([socket]));
    expect(status).toBe(1);
    expect(text).toBe(`${GREETING}\r\nThe server has ended this connection: this SSH key was removed\r\n`);
  });

  it.each([
    ["before it is open", new NotOpenedError()],
    ["afterwards", new Socket([], { code: 1008, reason: "too many connections" })],
  ])("because the session is closed to them, which is said %s, it is over", async (_when, closed) => {
    const { status, text } = await visited(new Terminal(), serverWith([closed]));
    expect([status, text]).toEqual([1, `${GREETING}${NOT_OPENED}\r\n`]);
  });

  it.each([
    ["a restart", new Socket([], { code: 1012 })],
    ["going away", new Socket([], { code: 1001 })],
    ["being cut off", new Socket([], { code: 1006 })],
    ["never having been", new NoAnswerError()],
    ["what cannot be read", new Socket(["\x10\x02zzzzzzzz:{}"], { hears: "never" })],
  ])("because of %s, it is made again", async (_why, lost) => {
    const { status, text, opened } = await visited(new Terminal(), serverWith([lost, new Socket(["back"])]));
    expect([status, text, opened]).toEqual([0, `${GREETING}\r\n${LOST}\r\nback`, ["build", "build"]]);
  });

  it.each([
    ["none", () => new NoAnswerError()],
    ["one that ended", () => new Socket([], { code: 1012 })],
  ])("goes nowhere what is typed after %s, until there is another", async (_what, lost) => {
    const socket = new Socket([], { hears: "y" });
    const server = serverWith([lost(), socket]);
    class Early extends Terminal {
      override async read(): Promise<Uint8Array | undefined> {
        while (this.typed.length === 1 && server.opened.length < 2) {
          await tick();
        }
        return super.read();
      }
    }
    // The rest of the choice, half a character and a command, before there is a session again.
    const typist = new Early(["1\rls", new Uint8Array([0xc3]), "rm -rf /\r", "y"]);
    expect((await visited(typist, server, "", { ...TIMES, reconnectDelayMs: 100 })).status).toBe(0);
    expect(socket.heard).toBe("y");
  });

  it("goes on with every key that is typed, and with none of them in the old one", async () => {
    const [first, second] = [new Socket([], { code: 1012 }), new Socket([], { hears: "abc" })];
    const server = serverWith([first, second]);
    const typist = new Typist();
    const visiting = visited(typist, server);
    await vi.waitFor(() => expect(server.opened).toHaveLength(2));
    for (const key of "abc") {
      await typist.type(key);
    }
    expect((await visiting).status).toBe(0);
    expect([first.sent, second.sent]).toEqual([[], ["a", "b", "c"]]);
    expect(logged.mock.calls).toEqual([["provide.uterm.gateway", { code: 1012, attempt: 1 }, "gateway_reconnect"]]);
  });

  it.each([
    [["x\x03"], true],
    [[], false],
  ])("may be left while there is none: %j", async (typed, stays) => {
    const times = { ...TIMES, reconnectDelayMs: 30_000 };
    const visiting = visited(new Terminal(typed, stays), serverWith([new NoAnswerError()]), "build", times);
    expect((await visiting).status).toBe(0);
  });

  it("may be left by a key that it was too late for", async () => {
    class Falling extends Socket {
      override async send(): Promise<void> {
        setTimeout(() => void super.send("over"), 20);
        throw new Error("closed");
      }
    }
    const socket = new Falling([], { hears: "over", code: 1012 });
    const times = { ...TIMES, reconnectDelayMs: 30_000 };
    expect((await visited(new Terminal(["x", "\x03"]), serverWith([socket]), "build", times)).status).toBe(0);
  });

  it("is over when the key is refused at the next", async () => {
    const server = serverWith([new Socket([], { code: 1012 }), new NotLetInError()]);
    const { status, text } = await visited(new Terminal(), server);
    expect([status, text]).toEqual([1, `${GREETING}\r\n${LOST}\r\n${NOT_LET_IN}\r\n`]);
  });

  it("is given up after so many attempts, unless one of them lasted", async () => {
    const times = { ...TIMES, reconnectDelayMs: 0 };
    const none = () => Array.from({ length: MAX_RECONNECTS + 1 }, () => new NoAnswerError());
    const { status, text } = await visited(new Terminal(), serverWith(none()), "build", times);
    expect([status, text]).toEqual([1, `${GREETING}${`\r\n${LOST}\r\n`.repeat(12)}${CANNOT_ASK}\r\n`]);
    const restarts = Array.from({ length: 20 }, () => new Socket([], { code: 1012 }));
    const steady = { ...times, steadyMs: 0 };
    expect((await visited(new Terminal(), serverWith([...restarts, new Socket()]), "build", steady)).status).toBe(0);
  });

  it("is counted as the first again when it lasted", async () => {
    const clock = { now: 0 };
    vi.spyOn(performance, "now").mockImplementation(() => clock.now);
    const lasting = new Socket([], { code: 1012 });
    lasting.close = async () => {
      clock.now += 1000;
    };
    const none = Array.from({ length: MAX_RECONNECTS }, () => new NoAnswerError());
    try {
      const times = { ...TIMES, reconnectDelayMs: 0, steadyMs: 1000 };
      const server = serverWith([none[0] as Error, lasting, ...none]);
      expect((await visited(new Terminal(), server, "build", times)).status).toBe(1);
      expect(server.opened).toHaveLength(MAX_RECONNECTS + 2);
    } finally {
      vi.restoreAllMocks();
    }
  });
});
