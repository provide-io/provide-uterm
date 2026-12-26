//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Receive limits apply to complete WebSocket messages, including any tunnel header. */
export interface MessageLimit {
  /** Allow 1 byte through 16 MiB, defaulting to 1 MiB. */
  maxMessageBytes?: number;
}

export const DEFAULT_MESSAGE_BYTES = 1_048_576;
export const MAX_MESSAGE_BYTES = 16_777_216;

export function messageByteLimit({ maxMessageBytes = DEFAULT_MESSAGE_BYTES }: MessageLimit = {}): number {
  if (!Number.isInteger(maxMessageBytes) || maxMessageBytes < 1 || maxMessageBytes > MAX_MESSAGE_BYTES) {
    throw new RangeError(`maxMessageBytes must be an integer from 1 to ${MAX_MESSAGE_BYTES}`);
  }
  return maxMessageBytes;
}
