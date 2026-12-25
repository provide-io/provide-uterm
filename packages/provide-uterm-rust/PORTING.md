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

## Hardening rules

The lint levels in `Cargo.toml` (`[lints]`) and `clippy.toml` are the floor:
`clippy::all` + `clippy::pedantic` denied, `unsafe` forbidden, and no
`unwrap`/`expect`/`panic!`/`todo!`/`unreachable!`/indexing-by-`str`-slice in
library code. Do not sprinkle `#[allow]`: a targeted `#[allow(clippy::x)]`
needs a one-line reason comment beside it.

- **No panic on untrusted input.** Anything that parses bytes, text, JSON,
  TOML, frames, tokens or user-supplied patterns returns a `Result` or a
  total value. Use `get()`/`split_at_checked`/iterators rather than indexing
  on lengths taken from input; use `checked_*`/`saturating_*` arithmetic on
  wire-derived numbers.
- **Validate parameters at the boundary.** Public constructors and functions
  reject out-of-range values (sizes, counts, timeouts, ids, enum strings) with
  a typed error, the same way the Go port does; newtypes or enums rather than
  bare strings/ints where the Go port constrains a value. Every limit the
  reference enforces (max frame size, max line length, max sessions) is
  enforced here, with the constant in `defaults` or at the top of the module.
- **Bound everything.** Buffers, queues, recursion depth, regex input, decode
  sizes and retry loops have explicit caps. `regex` (linear time) is the
  default for patterns that can meet untrusted text; a `fancy-regex` pattern
  on untrusted input needs a backtrack limit.
- **Secrets.** Compare MACs, tokens and digests in constant time (`subtle` or
  the `hmac` crate's `verify_slice`). Never log a secret, token or key; types
  that hold one do not derive `Debug` with the value visible. Randomness for
  ids/tokens comes from the OS CSPRNG (`rand::rngs::OsRng` / `getrandom`).
- **Property tests.** Every codec, parser, builder and state machine gets
  `proptest` properties beside its unit tests: round-trip (`decode(encode(x))
  == x`), no-panic on arbitrary bytes, chunking-invariance for incremental
  decoders (any split of the input yields the same output), idempotence and
  bounds where they apply.
- **Fuzzing.** Each untrusted-input surface gets a `cargo fuzz` target under
  `fuzz/fuzz_targets/` (one file per target, named `<module>_<surface>.rs`);
  the shared differential fuzz corpora in `conformance/fuzz/*.json` are
  replayed as ordinary tests by the modules they cover.
- **Supply chain.** Dependencies are crates.io-only, license-checked and
  advisory-checked (`deny.toml`, `make deny audit machete`). Add a dependency
  only when it is maintained and widely used; disable default features you do
  not need.
- **The gate.** `make quality-gate` = fmt-check, clippy, tests, rustdoc
  (`-D warnings`), coverage floor, cargo-deny, cargo-audit, cargo-machete.
  `make fuzz-smoke` and `make mutation-gate` run separately.

## Crate choices

One crate per job, so modules written in parallel agree. Add features, not
alternatives; disable default features that pull in what is not needed.

| Job | Crate |
|---|---|
| Async runtime | `tokio` (enable only the features a module needs) |
| WebSocket client and server framing | `tokio-tungstenite` (rustls) |
| HTTP client | `reqwest` 0.13 (`default-features = false`, `rustls-no-provider`), built with `.tls_backend_preconfigured(...)` from the shared TLS configuration |
| HTTP/WS server | `axum` |
| TLS | `rustls` with the **aws-lc-rs** provider and `rustls-platform-verifier` — never OpenSSL/native-tls, never the deprecated `ring` provider. One client configuration for the crate: `crate::client::wsconn::tls_config()`; build every TLS client from it (a private CA is added to a copy, verification is never switched off) |
| SSH client and server | `russh` |
| SQLite | `rusqlite` (`bundled`) |
| TOML | `toml` |
| JWT | `jsonwebtoken` |
| CLI | `clap` (derive) |
| PTY / Unix syscalls | `nix`, `rustix`; `portable-pty` to give a child a controlling terminal — `unsafe` stays forbidden in this crate |
| Random ids/tokens | `uuid` (v4), `rand` with `OsRng` |
| Hashing / MAC | `sha2`, `hmac`, `blake2`, `subtle` |
| Time | `std::time`; `jiff` where local wall-clock time or a formatted timestamp is needed (`chrono` fails the advisory gate) |
| Logging | `provide-telemetry` (`get_logger(Some("uterm.<module>"))`) |
| Test doubles | real loopback sockets on an ephemeral port (bind port 0); no fixed ports anywhere |

Network code must: bind/connect with explicit timeouts, cap message and
frame sizes, never disable certificate verification by default, and take its
default ports/timeouts from `defaults`. Async tests use `#[tokio::test]` and
must not sleep for fixed wall-clock time where an event can be awaited.

## Working in parallel

- Scratch files go in a directory of your own (`mktemp -d`), never loose in a
  shared temp directory, and you delete only what you created.
- Build output is large: when a module is finished, remove the worktree's
  `target/` and `fuzz/target/` directories.
- A dependency conflict in `Cargo.toml` is resolved as the union of both
  sides; lock files are regenerated, never hand-merged; `fuzz/Cargo.toml`
  keeps every target. Never commit a file with conflict markers.
