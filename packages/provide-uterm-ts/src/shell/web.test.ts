//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the shell asks of the web, and when it gives up. */

import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type Asked,
  download,
  MAX_DOWNLOAD_BYTES,
  RequestError,
  request,
  type Send,
  sendByFetch,
  type WebAnswer,
  type WebRequest,
} from "./index.ts";
import { MAX_REDIRECTS } from "./web.ts";

const URL_ASKED = "http://web.example/a/b";
const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes);
const answer = (said: Partial<WebAnswer> = {}): WebAnswer => ({
  status: 200,
  body: new Uint8Array(0),
  more: false,
  ...said,
});

/** A sender that gives these answers, one after the other, and what it was asked. */
function sender(...answers: Partial<WebAnswer>[]) {
  const asked: WebRequest[] = [];
  const send: Send = async (made) => {
    asked.push(made);
    return answer(answers[asked.length - 1]);
  };
  return { asked, send };
}
const asking = (send: Send, more: Partial<Asked> = {}): Asked => ({ maxBytes: 9, timeoutS: 5, send, ...more });

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("a request", () => {
  it("hands its sender all there is to know", async () => {
    const { asked, send } = sender({ status: 201 });
    expect(await request("POST", URL_ASKED, asking(send, { body: "text" }))).toEqual(answer({ status: 201 }));
    const { signal, ...rest } = asked[0] as WebRequest;
    expect(rest).toEqual({ method: "POST", url: URL_ASKED, body: "text", maxBytes: 9, timeoutS: 5 });
    expect(signal.aborted).toBe(false);
  });

  it.each([
    ["http:///x", "invalid URL: it names no host"],
    ["http:x", "invalid URL: it names no host"],
    ["https://?x", "invalid URL: it names no host"],
    ["http://\\x", "invalid URL: it names no host"],
    ["http://a:b/", "invalid URL"],
    ["xhttp://a/", "unsupported URL scheme (use http:// or https://)"],
    ["", "unsupported URL scheme (use http:// or https://)"],
  ])("is not made to %s", async (url, said) => {
    const { asked, send } = sender();
    await expect(request("GET", url, asking(send))).rejects.toThrow(new RequestError(said));
    expect(asked).toEqual([]);
  });

  it.each(["", "a b", "GET\r\nX", "get"])("has a method that is one: %j", async (method) => {
    const { asked, send } = sender();
    await expect(request(method, URL_ASKED, asking(send))).rejects.toThrow(`invalid method: ${method}`);
    expect(asked).toEqual([]);
  });

  it("takes the bytes of a redirect as they are, and percent signs with them", async () => {
    const { asked, send } = sender({ status: 302, location: "/\xc3\xa9 %20\x01" });
    await request("GET", URL_ASKED, asking(send));
    expect(asked[1]?.url).toBe("http://web.example/%C3%A9%20%20%01");
  });

  it("refuses a redirect that is no URL", async () => {
    const { asked, send } = sender({ status: 302, location: "http://a:b/" });
    await expect(request("GET", URL_ASKED, asking(send))).rejects.toThrow("invalid URL");
    expect(asked).toHaveLength(1);
  });

  it("asks for the head of what it is sent on to, if that is what it asked for", async () => {
    const { asked, send } = sender({ status: 303, location: "/c" });
    await request("HEAD", URL_ASKED, asking(send, { body: "text" }));
    expect(asked.map(({ method, body }) => [method, body])).toEqual([
      ["HEAD", "text"],
      ["HEAD", undefined],
    ]);
  });

  it.each([
    [301, "GET", undefined],
    [302, "GET", undefined],
    [303, "GET", undefined],
    [307, "POST", "text"],
    [308, "POST", "text"],
  ])("that is sent on with %i becomes a %s", async (status, method, body) => {
    const { asked, send } = sender({ status, location: "/c" });
    await request("POST", URL_ASKED, asking(send, { body: "text" }));
    expect(asked[1]).toMatchObject({ method, url: "http://web.example/c" });
    expect(asked[1]?.body).toBe(body);
  });

  it("is sent on ten times, and no more", async () => {
    const onward = Array.from({ length: MAX_REDIRECTS }, () => ({ status: 302, location: "/c" }));
    const enough = sender(...onward);
    expect((await request("GET", URL_ASKED, asking(enough.send))).status).toBe(200);
    expect(enough.asked).toHaveLength(MAX_REDIRECTS + 1);
    const many = sender(...onward, { status: 302, location: "/c" });
    await expect(request("GET", URL_ASKED, asking(many.send))).rejects.toThrow(new RequestError("too many redirects"));
    expect(many.asked).toHaveLength(MAX_REDIRECTS + 1);
  });

  it.each([300, 304, 305, 306])("takes %i for an answer, wherever it leads", async (status) => {
    const { asked, send } = sender({ status, location: "/c" });
    expect((await request("GET", URL_ASKED, asking(send))).status).toBe(status);
    expect(asked).toHaveLength(1);
  });

  it("is over in time, however many redirects it takes, and its sender is told", async () => {
    vi.useFakeTimers();
    let made: WebRequest | undefined;
    const send: Send = (last) => {
      made = last;
      return new Promise((resolve) => setTimeout(() => resolve(answer({ status: 302, location: "/c" })), 2000));
    };
    const over = expect(request("GET", URL_ASKED, asking(send))).rejects.toThrow(new RequestError("timed out"));
    await vi.advanceTimersByTimeAsync(4999);
    expect(made?.signal.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await over;
    expect(made?.signal.reason).toEqual(new RequestError("timed out"));
  });

  it("leaves no timer behind", async () => {
    vi.useFakeTimers();
    await request("GET", URL_ASKED, asking(sender().send));
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("a download", () => {
  it.each([
    [200, undefined],
    [299, undefined],
    [199, "HTTP Error 199"],
    [300, "HTTP Error 300: Multiple Choices"],
    [503, "HTTP Error 503: Service Unavailable"],
  ])("with the status %i", async (status, said) => {
    const { asked, send } = sender({ status, body: new Uint8Array([1]) });
    const read = download(URL_ASKED, send);
    await (said === undefined
      ? expect(read).resolves.toEqual(new Uint8Array([1]))
      : expect(read).rejects.toThrow(new RequestError(said)));
    expect(asked[0]).toMatchObject({ method: "GET", maxBytes: MAX_DOWNLOAD_BYTES, timeoutS: 30 });
  });

  it("is whole, or none", async () => {
    await expect(download(URL_ASKED, sender({ more: true }).send)).rejects.toThrow("longer than 32 MiB");
  });
});

describe("the platform's own way", () => {
  /** What the platform's `fetch` was called with, answering with `response`. */
  function platform(response: () => Response) {
    const calls: [string, RequestInit][] = [];
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      calls.push([url, init]);
      return response();
    });
    return calls;
  }
  const made = (more: Partial<WebRequest> = {}): WebRequest => ({
    method: "GET",
    url: URL_ASKED,
    maxBytes: 4,
    timeoutS: 5,
    signal: new AbortController().signal,
    ...more,
  });

  it("follows no redirect by itself, and says who asks", async () => {
    const calls = platform(() => new Response("moved", { status: 302, headers: { location: "/c" } }));
    const signal = new AbortController().signal;
    expect(await sendByFetch(made({ method: "PUT", body: "text", signal }))).toMatchObject({
      status: 302,
      location: "/c",
    });
    const headers = { "User-Agent": "provide-uterm/1.0" };
    expect(calls).toEqual([[URL_ASKED, { method: "PUT", body: "text", redirect: "manual", headers, signal }]]);
    await sendByFetch(made());
    expect(calls[1]?.[1]).not.toHaveProperty("body");
  });

  it.each([
    ["one part as long as may be", ["1234"], "1234", false],
    ["parts as long as may be", ["12", "34"], "1234", false],
    ["a part that is longer", ["12345"], "1234", true],
    ["parts that are longer", ["123", "45"], "1234", true],
    ["a part after all that may be", ["1234", "5"], "1234", true],
    ["nothing", [], "", false],
  ])("reads no more than is wanted: %s", async (_name, parts, read, more) => {
    let ended = false;
    const body = new ReadableStream({
      start(controller) {
        for (const part of parts) {
          controller.enqueue(new TextEncoder().encode(part));
        }
        if (!more) {
          controller.close();
        }
      },
      cancel() {
        ended = true;
      },
    });
    platform(() => new Response(body));
    const said = await sendByFetch(made());
    expect([text(said.body), said.more, ended]).toEqual([read, more, more]);
  });

  it("reads an answer that has no body", async () => {
    platform(() => new Response(null, { status: 204 }));
    expect(await sendByFetch(made())).toEqual({
      status: 204,
      location: undefined,
      body: new Uint8Array(0),
      more: false,
    });
  });

  it.each([
    ["the cause", new TypeError("fetch failed", { cause: new Error("connect ECONNREFUSED") }), "connect ECONNREFUSED"],
    ["that it failed", new TypeError("fetch failed"), "fetch failed"],
    [
      "that it failed, where the cause is empty",
      new TypeError("fetch failed", { cause: new Error("") }),
      "fetch failed",
    ],
    ["that it failed, where the cause is no error", new TypeError("no", { cause: "why" }), "no"],
  ])("says %s", async (_name, error, said) => {
    vi.stubGlobal("fetch", () => Promise.reject(error));
    await expect(sendByFetch(made())).rejects.toThrow(new RequestError(said));
  });
});
