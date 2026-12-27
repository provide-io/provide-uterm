//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { getLogger as provided } from "@provide-io/telemetry";
import type { Logger } from "./logger.ts";

/** The embedding application owns configuration. */
export const getLogger: (name: string) => Logger = provided;
