//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Reading the line of a public SSH key, and the names people give to things.
 *
 * A person pastes the content of `id_ed25519.pub`. Port of the Python module
 * `provide.uterm.server.ssh_key_text`; what is taken and what is refused is in
 * `docs/ard-ssh-gateway-login.md`, and the corpus `sshkeys` holds every port to
 * it.
 *
 * Whether the point of an elliptic key is on its curve is not asked: with a
 * point that is not, nobody can log in.
 */

import { createHash } from "node:crypto";

/** The longest line that is read, in bytes of UTF-8. */
export const MAX_KEY_LINE_BYTES = 16 * 1024;
export const MIN_RSA_BITS = 3072;
export const MAX_RSA_BITS = 16384;
/** The longest name of a key, in code points. */
export const MAX_KEY_NAME_CHARS = 64;

/** What a key is made of, after its type. */
type Shape =
  | { kind: "ed25519"; hardware: boolean }
  /** `point` is the length of an uncompressed one. */
  | { kind: "ecdsa"; hardware: boolean; curve: string; point: number }
  | { kind: "rsa" };

const SHAPES: ReadonlyMap<string, Shape> = new Map<string, Shape>([
  ["ssh-ed25519", { kind: "ed25519", hardware: false }],
  ["sk-ssh-ed25519@openssh.com", { kind: "ed25519", hardware: true }],
  ["ecdsa-sha2-nistp256", { kind: "ecdsa", hardware: false, curve: "nistp256", point: 65 }],
  ["ecdsa-sha2-nistp384", { kind: "ecdsa", hardware: false, curve: "nistp384", point: 97 }],
  ["ecdsa-sha2-nistp521", { kind: "ecdsa", hardware: false, curve: "nistp521", point: 133 }],
  ["sk-ecdsa-sha2-nistp256@openssh.com", { kind: "ecdsa", hardware: true, curve: "nistp256", point: 65 }],
  ["ssh-rsa", { kind: "rsa" }],
]);

const MESSAGES = {
  size: "the public key is longer than 16 KiB",
  private:
    "this is a private key, which nobody but its owner may see: make a new key pair, and add the file that ends in .pub",
  lines: "a public key is one line",
  characters: "the public key holds control characters",
  empty: "the public key is empty",
  dsa: "DSA keys are not taken",
  certificate: "certificates are not taken: add the key itself",
  options: "the line starts with options: add the key without them",
  type:
    "this is no public key of a type that is taken: " +
    "ssh-ed25519, ecdsa-sha2-nistp256/384/521, their sk- forms, and ssh-rsa from 3072 bits",
  damaged: "the public key is damaged: copy the whole line of the file that ends in .pub",
  rsa_size: "an RSA key needs 3072 to 16384 bits",
} as const;

/** Why a line is no key to log in with. */
export type KeyRefusal = keyof typeof MESSAGES;

/** Text that is no key to log in with; the message is for the person who sent it. */
export class SshKeyTextError extends Error {
  readonly reason: KeyRefusal;

  constructor(reason: KeyRefusal) {
    super(MESSAGES[reason]);
    this.reason = reason;
  }
}

/** A public key without its comment. */
export interface PublicKey {
  keyType: string;
  text: string;
  fingerprint: string;
}

const CERTIFICATE = /^.+-cert-v[0-9]+@openssh\.com$/;
const CONTROLS = /[\0-\x08\x0a-\x1f\x7f]/;
// What can hide or turn around the text beside it: the controls of ASCII and
// Latin-1, the breaks of lines and paragraphs, and the marks of direction.
const UNSEEN = /[\0-\x1f\x7f-\x9f\u200e\u200f\u2028-\u202e\u2066-\u2069]/g;

/** Whether a surrogate stands alone in `text`, which no UTF-8 can spell. */
export function hasHalfCharacter(text: string): boolean {
  return /\p{Cs}/u.test(text);
}

/** `text` without what a terminal would act on or a reader would not see. */
export function withoutControls(text: string): string {
  return text.replace(UNSEEN, "");
}

/** `text` without the spaces around it. No other white space. */
function trimmed(text: string): string {
  return text.replace(/^ +/, "").replace(/(?<! ) +$/, "");
}

/** Whether `text` can name something: not empty, not too long, no controls, no space around it. */
export function isPlainText(text: string, maxChars: number): boolean {
  return (
    text !== "" &&
    [...text].length <= maxChars &&
    text === trimmed(text) &&
    text === withoutControls(text) &&
    !hasHalfCharacter(text)
  );
}

/** `text` without the spaces around it, or nothing if it cannot name anything. */
export function cleanName(text: string): string | undefined {
  const name = trimmed(text);
  return isPlainText(name, MAX_KEY_NAME_CHARS) ? name : undefined;
}

/** Why a line whose first field is no type that is taken is refused. */
function whyNot(first: string, others: readonly string[]): KeyRefusal {
  if (first === "ssh-dss") {
    return "dsa";
  }
  if (CERTIFICATE.test(first)) {
    return "certificate";
  }
  const named = others.some((field) => SHAPES.has(field) || field === "ssh-dss" || CERTIFICATE.test(field));
  return named ? "options" : "type";
}

/** The strings that `blob` is made of, each with its length before it; nothing if it is cut short. */
export function wireStrings(blob: Buffer): Buffer[] | undefined {
  const parts: Buffer[] = [];
  let rest = blob;
  while (rest.length > 0) {
    const end = rest.length < 4 ? Number.POSITIVE_INFINITY : 4 + rest.readUInt32BE(0);
    if (rest.length < end) {
      return undefined;
    }
    parts.push(rest.subarray(4, end));
    rest = rest.subarray(end);
  }
  return parts;
}

/** How many bits the positive number in `part` has, if it is odd and spelt the one way there is. */
function oddBits(part: Buffer): number | undefined {
  const [first, second = 0] = part;
  // A zero before a first bit that is set, and no other.
  const oneWay = first !== undefined && first < 0x80 && (first > 0 || second >= 0x80);
  if (!oneWay || (part.readUInt8(part.length - 1) & 1) === 0) {
    return undefined;
  }
  return BigInt(`0x${part.toString("hex")}`).toString(2).length;
}

/** What is wrong with the two numbers of an RSA key. */
function rsaComplaint(parts: readonly Buffer[]): KeyRefusal | undefined {
  const [exponent, modulus] = parts;
  if (exponent === undefined || modulus === undefined || parts.length !== 2) {
    return "damaged";
  }
  const [exponentBits, bits] = [oddBits(exponent), oddBits(modulus)];
  // An odd number of one bit is 1.
  if (exponentBits === undefined || bits === undefined || exponentBits < 2 || exponentBits > 24) {
    return "damaged";
  }
  return bits < MIN_RSA_BITS || bits > MAX_RSA_BITS ? "rsa_size" : undefined;
}

/** What is wrong with the bytes of a key that says it is of the type `keyType`. */
function complaint(keyType: string, shape: Shape, blob: Buffer): KeyRefusal | undefined {
  const [type, ...parts] = wireStrings(blob) ?? [];
  if (type?.toString("latin1") !== keyType) {
    return "damaged";
  }
  if (shape.kind === "rsa") {
    return rsaComplaint(parts);
  }
  const wanted = shape.kind === "ed25519" ? [32] : [shape.curve.length, shape.point];
  // The application that a key in hardware is for: any.
  const lengths = parts.slice(0, wanted.length).map((part) => part.length);
  const sound =
    parts.length === wanted.length + Number(shape.hardware) &&
    lengths.join() === wanted.join() &&
    (shape.kind === "ed25519" || (parts[0]?.toString("latin1") === shape.curve && parts[1]?.[0] === 4));
  return sound ? undefined : "damaged";
}

/**
 * The key in `line`, as in `id_ed25519.pub`.
 *
 * @throws {SshKeyTextError} If it is not taken.
 */
export function parsePublicKey(line: string): PublicKey {
  if (Buffer.byteLength(line) > MAX_KEY_LINE_BYTES) {
    throw new SshKeyTextError("size");
  }
  if (line.includes("PRIVATE KEY-")) {
    throw new SshKeyTextError("private");
  }
  const text = line.replace(/^[ \t\r\n]+/, "").replace(/(?<![ \t\r\n])[ \t\r\n]+$/, "");
  if (/[\r\n]/.test(text)) {
    throw new SshKeyTextError("lines");
  }
  if (CONTROLS.test(text)) {
    throw new SshKeyTextError("characters");
  }
  const [keyType, ...others] = text.split(/[ \t]+/);
  if (keyType === undefined || keyType === "") {
    throw new SshKeyTextError("empty");
  }
  const shape = SHAPES.get(keyType);
  if (shape === undefined) {
    throw new SshKeyTextError(whyNot(keyType, others));
  }
  const [encoded = ""] = others;
  const blob = Buffer.from(encoded, "base64");
  // Another spelling of the same bytes would be the same key under another text.
  const reason = blob.toString("base64") === encoded ? complaint(keyType, shape, blob) : "damaged";
  if (reason !== undefined) {
    throw new SshKeyTextError(reason);
  }
  // 32 bytes end in one "=", which ssh-keygen leaves out.
  const digest = createHash("sha256").update(blob).digest("base64").slice(0, -1);
  return { keyType, text: `${keyType} ${encoded}`, fingerprint: `SHA256:${digest}` };
}
