//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `render`: draw a picture from the web.
 *
 * Port of `provide.uterm.shell.commands.render`.
 */

import type { LoadCodec } from "../render/codecs.ts";
import { imageToAnsiFrames, type PictureLimits } from "../render/picture.ts";
import type { CommandResult } from "./dispatcher.ts";
import { answered, CommandError, fetched, MAX_FPS, parseFlags } from "./flags.ts";
import { PROMPT } from "./output.ts";
import type { Send } from "./web.ts";

const USAGE = "render [--mode truecolor|256|16] [--cols N] [--rows N] [--fps N] [--loop] <url>";

/** How a host reads pictures. */
export interface PictureReading {
  /** Gives the decoders of JPEG and WebP. Without it there are none. */
  codec?: LoadCodec | undefined;
  /** For a host with less memory than others. */
  limits?: PictureLimits | undefined;
}

/** Fetch a picture and draw it. */
export function render(argument: string, send?: Send, reading?: PictureReading): Promise<CommandResult> {
  return answered(async () => {
    const flags = parseFlags(argument, USAGE, true);
    const file = await fetched(flags.url, send);
    const picture = await imageToAnsiFrames(file, { ...flags, ...reading }).catch((error: Error) => {
      throw new CommandError(`cannot decode image: ${error.message}`);
    });
    const fps = flags.fps ?? Math.min(picture.fps, MAX_FPS);
    return picture.frames.length === 1 || fps <= 0
      ? [`${picture.frames[0]}${PROMPT}`]
      : { frames: picture.frames, fps, loop: flags.loop };
  });
}
