//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// A worker that says what it was started with.
process.stdout.write(`${JSON.stringify(process.argv.slice(2))}\n`);
