//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The two decoders that are WebAssembly: mozjpeg for JPEG, libwebp for WebP.
 *
 * Whoever runs this gives them compiled ({@link LoadCodec}), since each platform
 * has its own way to come by them. They are asked for only when such a picture
 * comes.
 */

import type { Pixels } from "./resample.ts";

/** The formats that need one. */
export type CodecFormat = "jpeg" | "webp";

/** Gives the decoder of a format, compiled. */
export type LoadCodec = (format: CodecFormat) => Promise<WebAssembly.Module>;

/** Decodes the one picture of a file. */
export type Decode = (file: Uint8Array) => Pixels;

/** What the makers of the decoders hand out: a function that starts one. */
type Start = (options: {
  noInitialRun: boolean;
  print: (line: string) => void;
  printErr: (line: string) => void;
  instantiateWasm: (imports: WebAssembly.Imports, done: (instance: WebAssembly.Instance) => void) => object;
}) => Promise<{ decode(file: Uint8Array, ...more: unknown[]): Pixels | null }>;

const STARTS: Readonly<Record<CodecFormat, () => Promise<{ default: unknown }>>> = {
  jpeg: () => import("@jsquash/jpeg/codec/dec/mozjpeg_dec.js"),
  webp: () => import("@jsquash/webp/codec/dec/webp_dec.js"),
};
/** What each takes besides the file. JPEG: whether to turn the picture as its camera was held, which nobody else does. */
const MORE: Readonly<Record<CodecFormat, readonly unknown[]>> = { jpeg: [false], webp: [] };

const silent = () => undefined;

/**
 * Start a decoder for one file.
 *
 * It is a new one each time, with memory of its own: what a damaged file does to
 * it, or how much a large one takes, is gone with it.
 */
export async function startCodec(format: CodecFormat, load: LoadCodec | undefined, damaged: string): Promise<Decode> {
  if (load === undefined) {
    throw new Error("there is no decoder for it here");
  }
  const [module, start] = await Promise.all([load(format), STARTS[format]()]);
  const codec = await (start.default as Start)({
    noInitialRun: true,
    print: silent,
    printErr: silent,
    instantiateWasm: (imports, done) => {
      const instance = new WebAssembly.Instance(module, imports);
      done(instance);
      return instance.exports;
    },
  });
  return (file) => {
    let picture: Pixels | null;
    try {
      picture = codec.decode(file, ...MORE[format]);
    } catch {
      // A number, an object of its own or a trap: none of them says anything to a reader.
      picture = null;
    }
    if (picture === null) {
      throw new Error(damaged);
    }
    return picture;
  };
}
