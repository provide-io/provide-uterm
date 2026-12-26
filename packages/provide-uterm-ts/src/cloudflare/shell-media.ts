//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the shell of a Worker takes for pictures and recordings.
 *
 * A Worker has 128 MB for all that it does, in sessions of others too, where a
 * server has what its machine has. A picture takes up to 30 bytes for a pixel
 * while it is decoded and drawn, and its file is there twice for a moment.
 */

import type { CodecFormat, LoadCodec } from "../render/codecs.ts";
import type { PictureLimits } from "../render/picture.ts";
import { RequestError, type Send } from "../shell/web.ts";

/** The longest answer that is read. */
export const SHELL_DOWNLOAD_BYTES = 8 << 20;

/** The most that a picture may be: a screen of 1920x1080 pixels is less. */
export const SHELL_PICTURES: PictureLimits = {
  framePixels: 2 ** 21,
  pixels: 2 ** 26,
  outputChars: 2 ** 23,
  tooLarge: `image is too large for a Worker, which reads ${2 ** 21} pixels a frame, ${2 ** 26} in all, and writes ${2 ** 23} characters`,
};

/** The decoders, each as wrangler has compiled it. A Worker may not compile any itself. */
const DECODERS: Readonly<Record<CodecFormat, () => Promise<{ default: WebAssembly.Module }>>> = {
  jpeg: () => import("@jsquash/jpeg/codec/dec/mozjpeg_dec.wasm"),
  webp: () => import("@jsquash/webp/codec/dec/webp_dec.wasm"),
};

export const loadDecoder: LoadCodec = async (format) => (await DECODERS[format]()).default;

/** The same way to ask, for no more than a Worker has room for. */
export function reading(send: Send): Send {
  return async (request) => {
    const maxBytes = Math.min(request.maxBytes, SHELL_DOWNLOAD_BYTES);
    const answer = await send({ ...request, maxBytes });
    if (answer.more && maxBytes < request.maxBytes) {
      throw new RequestError(`longer than ${SHELL_DOWNLOAD_BYTES >> 20} MiB, which is what a Worker reads`);
    }
    return answer;
  };
}
