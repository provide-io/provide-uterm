//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `ushell`: a small command shell that needs no other process.
 *
 * It evaluates no code. What it asks of the web goes through a {@link Send} of
 * whoever runs it, and nothing here needs a module of Node's.
 */

export * from "./cast.ts";
export * from "./commands.ts";
export * from "./connector.ts";
export * from "./dispatcher.ts";
export * from "./fetch.ts";
export * from "./flags.ts";
export * from "./help.ts";
export * from "./kept-screen.ts";
export * from "./line-buffer.ts";
export * from "./output.ts";
export * from "./render.ts";
export * from "./web.ts";
