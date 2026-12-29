//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// Package interop holds the live Go↔Python runtime interop proof.
//
// Unlike the conformance package (which compares Python-authored input→output
// vectors against the Go port entirely OFFLINE), this package starts a REAL
// Python `uterm server` subprocess and drives it from the Go client over the
// actual wire — REST plus the inline DLE/STX WebSocket control channel. It is
// the single test that proves the two implementations interoperate at runtime,
// not merely that they agree byte-for-byte on frozen vectors.
//
// Without uv or Python dependencies, this test skips by default. Set
// UTERM_REQUIRE_GO_INTEROP=1 to fail on missing prerequisites, as CI does
// in its dedicated make interop-test step.
package interop
