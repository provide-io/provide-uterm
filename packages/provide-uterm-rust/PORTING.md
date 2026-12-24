<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Porting conventions

How a surface is ported into this crate. Every module follows the same rules
so the crate reads as one port rather than as many.

## Sources of truth

- **Behaviour**: the Python reference (`packages/provide-uterm*/src/provide/uterm/...`).
- **Shape**: the Go port (`packages/provide-uterm-go/<package>/`). A Rust module
  `src/<package>/` ports the Go package of the same name: same public surface
  (snake_case functions, CamelCase types), same semantics, same edge cases.
  Read the Go source *and its tests* — the tests pin the edge cases. The C#
  (`packages/provide-uterm-csharp/src/Provide.Uterm/<Namespace>/`) and
  TypeScript (`packages/provide-uterm-ts/src/<module>/`) ports are useful
  cross-checks when Go is ambiguous.

## Parity evidence

- Differential goldens generated from CPython are **shared with the Go port**
  and read in place — never copied, so there is one corpus and nothing to
  drift. From a test:

  ```rust
  const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"),
      "/../provide-uterm-go/frames/testdata/python_golden.json");
  ```

  Shared behaviour vectors also live in `spec/behavior_vectors.json` and
  `packages/provide-uterm-ts/testdata/` (large CPython corpora per module).
- Every golden case the Go test replays, the Rust test replays, byte-for-byte.
- Port the Go unit tests too (table-driven cases translate directly). Expected
  values are never hand-guessed: take them from a golden, a Go test, or a
  recorded `uv run python -c ...` run at the repo root (note the source in a
  comment).
- Test-first: write the tests against the intended API, see them fail on
  behaviour, then implement.

## Code rules

- SPDX header (the two `//` lines at the top of `src/lib.rs`) on every file.
- No source file over **777 lines** (repo-wide cap). Split into submodules.
- `unsafe` is denied crate-wide. `cargo clippy --all-targets -- -D warnings`
  and `cargo fmt --check` must be clean.
- Public items carry doc comments (`missing_docs` warns).
- Unit tests inline (`#[cfg(test)] mod tests`, or a sibling `tests.rs` when
  the file would pass the cap); golden/differential tests in
  `tests/<module>_*.rs`.
- Errors: `thiserror` enums per module. No `unwrap`/`expect` on fallible
  runtime paths in library code.
- JSON: `serde_json` is built with `arbitrary_precision` + `preserve_order`.
  A decoded number keeps Python's int/float distinction (`1` vs `1.0`) — do
  not round-trip numbers through `f64`. CPython-canonical encoding
  (`json.dumps` separators, `ensure_ascii`, float repr, `sort_keys`) lives in
  `pycompat`.
- Bytes vs text: Python `str`/latin-1/CP437 distinctions matter on the wire.
  Follow the Go port's choice (`[]byte` → `&[u8]`/`Vec<u8>`, `string` holding
  arbitrary bytes → `Vec<u8>`, not `String`).
- Regex: `regex` crate first; `fancy-regex` only where the Python pattern
  needs look-around or back-references.
- Logging/tracing: `provide-telemetry` only. Never depend on OpenTelemetry
  directly.
- Prefer maintained crates over hand-rolled code where no wire format is at
  stake (tokio, axum, tokio-tungstenite, russh, rusqlite, jsonwebtoken, toml,
  clap). Hand-port where parity depends on exact semantics (`vt` ← pyte).
- No hardcoded ports or URLs outside `defaults`.
- Known accepted deviations carry over from the Go port: builders omit
  explicit-null fields; an absent optional is `None`.
