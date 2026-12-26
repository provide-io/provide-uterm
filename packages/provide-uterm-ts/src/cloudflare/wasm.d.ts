//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What wrangler makes of a file of WebAssembly: a module that is compiled when the Worker is put up. */
declare module "*.wasm" {
  const compiled: WebAssembly.Module;
  export default compiled;
}
