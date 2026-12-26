//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { constants, deflateSync } from "node:zlib";

/** Compress filtered scanlines into the zlib stream carried by a PNG IDAT chunk.
 * Z_RLE keeps the match choices consistent with CPython across platforms. */
export function encodePngData(raw: Uint8Array): Uint8Array {
  return new Uint8Array(deflateSync(raw, { level: 9, strategy: constants.Z_RLE }));
}
