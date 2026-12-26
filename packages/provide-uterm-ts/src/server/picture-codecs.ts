//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where this server has the decoders of JPEG and WebP: in the packages they come in, compiled at the first use. */

import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import type { CodecFormat, LoadCodec } from "../render/codecs.ts";

const FILES: Readonly<Record<CodecFormat, string>> = {
  jpeg: "@jsquash/jpeg/codec/dec/mozjpeg_dec.wasm",
  webp: "@jsquash/webp/codec/dec/webp_dec.wasm",
};

const compiled = new Map<CodecFormat, Promise<WebAssembly.Module>>();

/** The decoder of a format, compiled once for all who ask. */
export const loadCodec: LoadCodec = (format) => {
  let module = compiled.get(format);
  if (module === undefined) {
    const file = createRequire(import.meta.url).resolve(FILES[format]);
    module = readFile(file).then((code) => WebAssembly.compile(code));
    // Another try may do better: there was no file to open, for instance.
    module.catch(() => compiled.delete(format));
    compiled.set(format, module);
  }
  return module;
};
