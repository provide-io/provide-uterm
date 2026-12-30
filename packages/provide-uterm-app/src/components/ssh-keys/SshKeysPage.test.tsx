//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppBootstrap } from "../../api/types";
import { SshKeysPage } from "./SshKeysPage";

const bootstrap: AppBootstrap = {
  page_kind: "ssh-keys",
  title: "Lab",
  app_path: "/app",
  assets_path: "/assets",
};

const LAPTOP = {
  fingerprint: "SHA256:ab/c+d",
  public_key: "ssh-ed25519 AAAA",
  key_type: "ssh-ed25519",
  name: "laptop",
  subject_id: "alice",
  tenant_id: "acme",
  role: "operator",
  created_at: 1_800_000_000,
  created_by: "alice",
  last_seen_at: 1_800_000_000,
  last_used_at: null as number | null,
  expires_at: null as number | null,
  refused: null as string | null,
};

interface Sent {
  method: string;
  path: string;
  body: unknown;
}

/** A server that holds keys, and what was asked of it. */
let held: (typeof LAPTOP)[];
let sent: Sent[];
let answers: Map<string, () => Response | Promise<Response>>;

function answer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status });
}

beforeEach(() => {
  held = [];
  sent = [];
  answers = new Map();
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const method = init.method ?? "";
    sent.push({ method, path, body: init.body === undefined ? undefined : JSON.parse(String(init.body)) });
    const said = answers.get(method);
    if (said) return said();
    if (method === "GET") return answer(held);
    if (method === "DELETE") {
      held = held.filter((key) => !path.endsWith(encodeURIComponent(key.fingerprint)));
      return answer({ ok: true });
    }
    const key = { ...LAPTOP, name: "added" };
    held = [...held, key];
    return answer(key);
  });
});

afterEach(() => vi.unstubAllGlobals());

const line = () => screen.getByLabelText(/^Public key/);
const name = () => screen.getByLabelText(/^Name/);
const add = () => screen.getByRole("button", { name: /^Add/ });

async function open(...keys: Partial<typeof LAPTOP>[]) {
  held = keys.map((key) => ({ ...LAPTOP, ...key }));
  render(<SshKeysPage bootstrap={bootstrap} />);
  await waitFor(() => expect(screen.queryByText("Loading…")).toBeNull());
}

describe("the keys of a person", () => {
  it("says so when there are none", async () => {
    await open();
    expect(screen.getByText(/No key is registered yet/)).toBeInTheDocument();
    expect(sent).toEqual([{ method: "GET", path: "/api/ssh-keys", body: undefined }]);
  });

  it("shows what a key is and what it may do", async () => {
    await open({});
    const row = within(screen.getByRole("listitem"));
    expect(row.getByText("laptop")).toBeInTheDocument();
    expect(row.getByText("SHA256:ab/c+d")).toBeInTheDocument();
    const added = new Date(LAPTOP.created_at * 1000).toLocaleDateString();
    expect(row.getByText(`ssh-ed25519 · opens sessions as operator · added ${added} · never used`)).toBeInTheDocument();
  });

  it("shows who gave a key, how long it is good, and when it was used", async () => {
    await open({ created_by: "root", expires_at: 1_800_086_400, last_used_at: 1_800_000_060 });
    const facts = screen.getByText(/^ssh-ed25519 ·/).textContent;
    expect(facts).toContain("by root");
    expect(facts).toContain(`last used ${new Date(1_800_000_060_000).toLocaleString()}`);
    expect(facts).toContain(`good until ${new Date(1_800_086_400_000).toLocaleString()}`);
  });

  it.each([
    ["idle_key", /^Paused/],
    ["expired_key", "Expired"],
  ])("says why a key opens nothing: %s", async (refused, text) => {
    await open({ refused });
    expect(screen.getByText(text)).toBeInTheDocument();
  });

  it("says why they cannot be shown", async () => {
    answers.set("GET", () => answer({ detail: "authentication required" }, 401));
    render(<SshKeysPage bootstrap={bootstrap} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Your keys cannot be shown: authentication required");
    expect(screen.queryByText(/No key is registered yet/)).toBeNull();
  });

  it.each([
    ["no words", () => answer({ detail: [{ msg: "x" }] }, 500), "the server answered 500"],
    ["no JSON", () => new Response("<html>", { status: 502 }), "the server answered 502"],
    ["not a list", () => answer({}), "validation failed at keys: expected array"],
    ["no key", () => answer([7]), "validation failed at keys[0]: expected object"],
    ["an unknown state", () => answer([{ ...LAPTOP, refused: "x" }]), "keys[0].refused"],
    ["no connection", () => Promise.reject(new TypeError("Failed to fetch")), "Failed to fetch"],
    ["no error at all", () => Promise.reject("gone"), "gone"],
  ])("puts up with an answer that is none: %s", async (_, said, text) => {
    answers.set("GET", said);
    render(<SshKeysPage bootstrap={bootstrap} />);
    expect(await screen.findByRole("alert")).toHaveTextContent(text);
  });
});

describe("adding a key", () => {
  it("sends the line and the name, and shows the key", async () => {
    await open();
    expect(add()).toBeDisabled();
    fireEvent.change(line(), { target: { value: "ssh-ed25519 AAAA alice@laptop at home\n" } });
    expect(name()).toHaveValue("alice@laptop at home");
    fireEvent.change(name(), { target: { value: "mine" } });
    fireEvent.click(add());
    expect(await screen.findByText("added")).toBeInTheDocument();
    expect(sent[1]).toEqual({
      method: "POST",
      path: "/api/ssh-keys",
      body: { public_key: "ssh-ed25519 AAAA alice@laptop at home\n", name: "mine" },
    });
    await waitFor(() => expect(line()).toHaveValue(""));
    expect(name()).toHaveValue("");
  });

  it("does not write over a name that somebody chose", async () => {
    await open();
    fireEvent.change(name(), { target: { value: "mine" } });
    fireEvent.change(line(), { target: { value: "ssh-ed25519 AAAA alice@laptop" } });
    expect(name()).toHaveValue("mine");
  });

  it("needs a name when the line has none", async () => {
    await open();
    fireEvent.change(line(), { target: { value: "ssh-ed25519 AAAA" } });
    expect(add()).toBeDisabled();
    fireEvent.change(name(), { target: { value: " " } });
    expect(add()).toBeDisabled();
  });

  it("keeps what was typed when the server refuses it, and says why", async () => {
    await open();
    answers.set("POST", () => answer({ detail: "this key is registered already" }, 409));
    fireEvent.change(line(), { target: { value: "ssh-ed25519 AAAA laptop" } });
    fireEvent.click(add());
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "The key was not added: this key is registered already",
    );
    expect(line()).toHaveValue("ssh-ed25519 AAAA laptop");
    expect(add()).toBeEnabled();
    fireEvent.change(line(), { target: { value: "ssh-ed25519 BBBB laptop" } });
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("asks once while the server thinks", async () => {
    await open();
    answers.set("POST", () => new Promise(() => {}));
    fireEvent.change(line(), { target: { value: "ssh-ed25519 AAAA laptop" } });
    fireEvent.click(add());
    expect(await screen.findByRole("button", { name: "Adding…" })).toBeDisabled();
  });

  it("says what failed even if it is no error", async () => {
    await open();
    answers.set("POST", () => Promise.reject("gone"));
    fireEvent.change(line(), { target: { value: "ssh-ed25519 AAAA laptop" } });
    fireEvent.click(add());
    expect(await screen.findByRole("alert")).toHaveTextContent("The key was not added: gone");
  });

  it.each([
    ["OpenSSH", ["-----BEGIN OPENSSH", "PRIVATE KEY-----"].join(" ")],
    ["PEM", ["-----BEGIN RSA", "PRIVATE KEY-----"].join(" ")],
    ["PuTTY", "PuTTY-User-Key-File-3: ssh-ed25519"],
  ])("neither keeps nor sends a private key: %s", async (_, text) => {
    await open();
    fireEvent.change(line(), { target: { value: `${text}\nabc` } });
    expect(screen.getByRole("alert")).toHaveTextContent("That is a private key");
    expect(line()).toHaveValue("");
    expect(name()).toHaveValue("");
    expect(add()).toBeDisabled();
    expect(sent).toHaveLength(1);
  });
});

describe("removing a key", () => {
  it("asks first, and says what comes of it", async () => {
    await open({});
    fireEvent.click(screen.getByRole("button", { name: "Remove laptop" }));
    expect(screen.getByText(/is cut off at once/)).toBeInTheDocument();
    const keep = screen.getByRole("button", { name: "Keep" });
    expect(keep).toHaveFocus();
    expect(keep).toHaveAccessibleDescription(/cut off/);
    fireEvent.keyDown(keep, { key: "Escape" });
    expect(screen.getByRole("button", { name: "Remove laptop" })).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "Remove laptop" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep" }));
    expect(screen.queryByText(/is cut off at once/)).toBeNull();
    expect(sent).toHaveLength(1);
  });

  it("removes the key that was meant", async () => {
    await open({}, { fingerprint: "SHA256:other", name: "desktop" });
    fireEvent.click(screen.getByRole("button", { name: "Remove laptop" }));
    fireEvent.click(screen.getByRole("button", { name: "Remove laptop now" }));
    await waitFor(() => expect(screen.queryByText("laptop")).toBeNull());
    expect(screen.getByText("desktop")).toBeInTheDocument();
    expect(sent[1]).toEqual({ method: "DELETE", path: "/api/ssh-keys/SHA256%3Aab%2Fc%2Bd", body: undefined });
  });

  it("says why a key is still there", async () => {
    await open({});
    answers.set("DELETE", () => answer({ detail: "sign in yourself to remove an SSH key" }, 403));
    fireEvent.click(screen.getByRole("button", { name: "Remove laptop" }));
    fireEvent.click(screen.getByRole("button", { name: "Remove laptop now" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "laptop was not removed: sign in yourself to remove an SSH key",
    );
    expect(screen.getByRole("button", { name: "Remove laptop" })).toBeEnabled();
  });
});
