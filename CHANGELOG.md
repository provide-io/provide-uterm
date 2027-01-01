# Changelog

All notable changes to provide-uterm are documented in this file.

## [Unreleased]

## [0.8.0] — 2027-01-01

### Added

- Run a persistent Unix PTY in Rust, Python, Go, C# or Node. Use the host
  SDK to read the screen, send bytes, observe attachment changes, filter
  outbound output, request a local key and collect the child exit status.
- Attach locally while the host remains in control. Resize the shared grid
  and restore full-screen applications when joining late.
- Declare external workers on the hub for lifecycle tracking, control leases
  and recording. Configure server output policies with built-in rules or a webhook.
- Embed a terminal with an injected xterm dependency, fixed columns, zoom and pan.

## [0.7.0] — 2026-12-31

### Added

- Run `uterm doctor` for local setup checks. Use `--json` for automation in
  Python, Rust, Go, C# and TypeScript. Follow the [recorded walkthrough](demo/onboarding/README.md)
  and check the [live interoperability results](https://uterm.io/features/ports/#test-interoperability)
  for the tested revision.
- Use `uterm open` to sign in to a running local dashboard. A one-time link
  expires after two minutes. Use `--no-browser` to open it manually.
- Generate an MCP host configuration with `uterm mcp-config`. It defaults
  to the viewer role.
- Save and restore Panels layouts, follow another participant's scroll
  position and review desktop and terminal snapshots together.
- Use the command menu and keyboard controls to navigate sessions, manage
  workspaces and reconnect to a terminal.

### Changed

- All five CLIs print the local package version and language with
  `--version` or `-V`, for example `uterm 0.7.0 (Rust)`. Use
  `uterm-ts --version` for the npm command.
- Dashboard filters and replay position can be shared in links. Input
  history clears when control is lost or the session disconnects.
- Browser controls distinguish viewing from operating a session. The
  built-in shell is displayed as `ushell`. Existing identifiers stay the same.
- Upgrade the Python packages together. The server depends on the matching
  0.7.0 core, client and annotation packages.

### Fixed

- Go TCP forwarding finishes processing received frames before registering the
  next connection, preventing a late frame from reaching the next client.
- All five servers recheck session access when a deadline passes during a
  successful access decision.

- Inspect keeps a paused request and unsent edits visible if a disconnected
  socket prevents sending an action. Retry manually after reconnecting.
- C# reports its package version in diagnostics and server defaults.
- The standalone manager honors `--log-level` in Rust, Python, TypeScript,
  Go and C#. Embedded managers preserve the host's logging configuration.
- The Windows C# SSH gateway now handles rejected peer keys consistently
  when the platform wraps a cryptographic error.
- Python avoids redundant JSON encoding for ordinary integer scroll positions
  and ranges. Invalid updates still leave the stored presence unchanged.
- The Python server and CLI extras install the annotation package required
  at startup.
- Editable Python installs refresh package metadata when the version changes.

## [0.6.0] — 2026-12-27

### Added

- Use the [Rust crate](packages/provide-uterm-rust/README.md) to embed a terminal,
  connect a client or run the server and command-line tools.
- Host sessions with TypeScript on Node.js or use the TypeScript Worker.
  The [feature comparison](docs/protocol-matrix.md) covers all five hosted
  servers, their SDKs and both Workers.
- Choose UTF-8 (the default) or CP437 for both directions of an SSH session
  with `connector_config.encoding`.
- Late viewers of a shared terminal see the current screen when they join.
  The hosted server clears the screen when the session closes.
- Replay shows elapsed time from the start of the recording. The
  [VNC walkthrough](README.md#remote-desktops-over-vnc) follows a connection
  and a click from the browser to the desktop.

### Changed

- Install the Python packages together at 0.6.0. The server and core share
  configuration defaults introduced in this release.
- The built-in `ushell` command shell requires administrator access. Connecting
  a worker preserves the configured keyboard control mode.
- All five runtimes use provide-telemetry. Applications embedding a server
  retain control of their telemetry configuration.

## [0.5.6] — 2026-09-10

The fan-out response budget means the same thing in all four ports, the Go
module is consumable by version again, a graphical desktop joins the agent
fleet with a real RFB client in three of four ports, and the Python packages
run cleanly on Windows for the first time.

### Added

- **A graphical target (VNC/RFB desktop) joins the agent fleet, with a client
  in Go, TypeScript, and Python.** `gui/attach` now reaches a real screen —
  click, type, and screenshot a nested desktop the same way the terminal
  fleet is driven — and the demo set was re-recorded end-to-end so every
  capture matches what the manifest actually serves.

### Fixed

- **The `uterm` CLI, core recording, the SSH gateway, and the SQLite
  control-plane URL parser were all broken on Windows** — most of it outright
  crashes, some of it silent security gaps. An eager import of a POSIX-only
  PTY-capture module at parser-construction time took down `uterm`, `uterm
  server`, and even `uterm --help`; `os.O_NOFOLLOW`/`os.fchmod`, used
  unconditionally, don't exist there, so recording/logging never worked at
  all (now guarded, with a real if TOCTOU-imperfect `Path.is_symlink()`
  fallback so the symlink check isn't just silently dropped); SSH host keys
  broke on every restart past the first because Windows can't represent POSIX
  mode `0o600`; and the sqlite URL resolver now handles drive letters, bare
  drive roots, and the common 2-slash typo instead of crashing deep inside
  `mkdir`. Found and fixed by actually running the suite on a Windows 11 box,
  not by reasoning about it — the packages had only ever run on
  `ubuntu-latest` in CI.

- **A response cut off at `max_response_ms` was reported as a complete one.**
  Every port returned `ok` for a member that was still producing output when the
  budget expired, so a truncated transcript was indistinguishable from a member
  that simply finished quickly. All four now report such a member in
  `failed_members` and keep its partial output on the row, and it is left out of
  the divergence vote — comparing a cut-off transcript against complete ones
  flags the healthy members as the divergent ones.

- **The rule itself was wrong twice before it was right.** Deriving truncation
  from *which exit* the collect took fails any group whose quiesce window is
  longer than its cap: those always end at the cap, so every member was reported
  cut off even after answering and going quiet. It is derived from what is still
  queued at exit instead. C# had the same defect in a third form — a throw
  whenever the budget cut a read short, regardless of what had been collected —
  now narrowed to when nothing was collected, which is the case its shared
  `OperationBudget` actually needs it for.

- **The C# scenario never ran the code it claimed to test.** Its harness made
  `SendWorkerAsync` return a task that never completed, so the member failed for
  never having been delivered to and the collector, the budget and the
  truncation decision never executed. All four harnesses now drive it with real
  continuous output.

- **A data race in the Go `EventBus`.** `Subscription.dropped` was a plain `int`
  incremented from `deliver`, which `Enqueue` calls after releasing the bus lock.
  Unreachable while only one goroutine enqueued per worker; `-race` reports it
  the moment that stops being true. Now `atomic.Int64`.

- **`RunHandshakeAndLoop` carried an always-true error guard** that staticcheck
  reported only intermittently, because golangci-lint's cache is content-keyed
  and shared across checkouts.

### Changed

- **The static gate runs the contract validators' own tests.** They live in
  `tests/conformance/`, outside the default pytest testpaths, so their only CI
  home was the three-language `live-matrix` job — rewording a validator's error
  message went red twenty minutes later on a change that touched no backend.

- **`check_version_consistency.py` compares every `packages/*/VERSION` against
  the root.** It read the root and then only inspected `pyproject.toml` files,
  so a package VERSION could disagree with the release and the gate stayed
  green. The npm-side check in `version-consistency.test.ts` already enforced
  this; the static gate now enforces the same rule, where `--fix` can repin it.

- **The mutation-testing perimeter closed several files it had been
  listing without actually enforcing.** `hub/router.py` was an 11-line
  re-export shim while the router service's real code sat in four unlisted
  sibling modules, and the approval store was absent outright; the graphical
  REST surface (`routes/rest_gui.py`) and the VNC recorder were never
  mutation-tested at all. All are now on the perimeter at `killed==100`, and
  `tests/scripts/test_mutation_perimeter_shims.py` enforces going forward
  that a perimeter entry naming a re-export shim also names the module doing
  the real work.

- **Release tooling derives intra-workspace dependency floors and the Go/NuGet
  version from the root `VERSION` file** instead of repeating a literal —
  the gap that let the Go and C# ports drift for five versions behind what
  the Python packages actually shipped.

## [0.5.5] — 2026-08-30

The Go and C# ports learn what version they are, and the C# port is published to
NuGet for the first time.

### Fixed

- **Two ports had no version at all.** The release consistency check walks
  `packages/*/VERSION`, and neither port had that file, so neither was compared
  against anything while the six Python packages went 0.5.0 to 0.5.4. C# carried
  a literal `<Version>0.0.0-dev</Version>`; Go carried `"0.0.0-dev"` twice — in
  `cli.Version` and the server default — plus an MCP `serverVersion` stranded at
  `"0.1.0"`, five minor versions behind what the same binary reported elsewhere.
  `uterm version` printed `0.0.0-dev` on a 0.5.4 build.

  Both now read a `VERSION` file rather than repeating a literal: MSBuild reads
  it directly, and Go embeds it from the module root, which is why the embedding
  package lives there — `go:embed` cannot reach a parent directory. Adding the
  files is what brings both ports under the consistency check for the first
  time; verified by skewing one and watching the check fail by name.

  This is the same shape as `provide-uterm-annotation` sitting at 0.5.1 through
  two releases: not a mistake anyone made, a place no gate reached.

### Release

- **`Provide.Uterm` is published to NuGet.** Packaging metadata gains the
  project and repository URLs — the old nuspec carried a bare commit SHA with no
  URL, which tells a consumer nothing — plus tags and the readme `pack` warned
  about. Symbols ship as a `.snupkg` with SourceLink and embedded untracked
  sources, so a consumer can step into the package instead of guessing;
  `ContinuousIntegrationBuild` is set only on CI, where the checkout path is
  stable enough for a deterministic build. The four `cmd/` executables are
  marked `IsPackable=false`, since a solution-wide pack was emitting a package
  per CLI. Pack goes from `Provide.Uterm.0.0.0-dev.nupkg` carrying one DLL to
  `Provide.Uterm.<version>.nupkg` plus symbols.
- **Publishing is by trusted publishing, not a stored key.** `NuGet/login`
  exchanges the workflow's OIDC token for a short-lived key, so there is no
  long-lived credential to leak or rotate — the same model the PyPI jobs in the
  same file already used. The job runs in the `nuget` environment because the
  environment name is part of the OIDC subject claim and the `release-provide-
  uterm` policy pins it; without it the token stops matching and the exchange
  fails as a permissions error rather than as a mismatch. A login failure fails
  the release on purpose: degrading it to "packed but not pushed" is exactly how
  a package goes quietly unpublished for three versions. The job needs only
  `build`, so it cannot hold up the PyPI or signing jobs, and it refuses to push
  when the release tag and the `VERSION` file disagree — a feed does not forget
  a mislabelled package.

## [0.5.4] — 2026-08-30

A concurrency fix in the C# fan-out collector, the cross-port divergence it had
been hiding, and the removal of a CI workflow that had never once succeeded.

### Fixed

- **The fan-out quiesce window could discard output that had already
  arrived.** `OutputCollector.CollectAsync` armed `CancelAfter(quiesceMs)`
  before it called `ReadAsync`. A reader checks its cancellation token before
  its buffer — `ChannelReader.ReadAsync` does exactly that — so once the window
  expired the read threw even with output waiting, the collector took the
  exception for silence, and the member's output came back empty while the item
  stayed in the channel. The read now starts first and the window is armed only
  if it did not complete synchronously: output already in hand has not been
  quiet for any length of time, so no deadline outranks it.

  The end-to-end flake does not reproduce on demand — 25/25 scenario runs and
  2000/2000 targeted collects under a squeezed thread pool all passed, because
  the losing window is microseconds wide. What is demonstrable is the primitive
  and the ordering, so the fix removes the window rather than narrowing it.

### Testing and CI

- **The C# fan-out scenarios quiesce for 1ms, like the other three ports.**
  The fixture is a differential-parity suite, so a number that differs between
  ports has to earn it, and 25 did not: `97ae9ace` raised it to stabilize the
  suite, which worked by widening the racing window 25× rather than closing it,
  and spent a quarter of the then-100ms response budget doing so. Python and
  TypeScript never needed it — a cooperative single-threaded loop cannot let a
  timer beat a ready item — and Go arms its timer immediately before the
  `select`, leaving a window narrower by orders of magnitude.
- **`OutputCollector` has direct tests.** It was reached only through the
  controller. The new ones pin the boundary between quiesced and cut short:
  buffered output survives, silence ends the collect well inside the budget, a
  read the budget cuts short still propagates cancellation, `term` wins over
  `snapshot`, and the disconnect sentinel returns immediately.
- **`mutation-csharp.yml` is gone, superseded by `csharp-mutation-gate`.** It
  ran a bare `dotnet stryker` from the package root against a config with no
  `mutate` glob, so it mutated the whole project with no budget, and it never
  once finished: of its last 100 runs, 92 were cancelled at GitHub's
  360-minute job limit, 5 failed, and none succeeded, back to 2026-08-15. Each
  cancellation burned a six-hour runner for nothing, and because the
  concurrency group is keyed on `run_id` for pushes they accumulated rather
  than superseded — three were in flight at once. It would not have gated
  anything even had it finished, with `break` left at the default 0.
  `ci/stryker_gate.py` already does this properly, over a six-file perimeter
  with a test-case filter and a budget. Its package-root `stryker-config.json`
  goes with it; nothing else read it.
- **The empty duplicate `dotnet-tools.json` is gone.** It carried
  `"tools": {}` and was never consulted; `.config/dotnet-tools.json` is what
  dotnet resolves, verified from both the package root and the test project.
  Its `isRoot: true` would have stopped the upward walk had anything read it.

### Documentation

- **Corrected what `--no-cache-dir` buys in `install_from_testpypi.sh`.** The
  comment called a retry loop around a cached negative answer "decorative",
  claiming all sixty attempts would re-read the same stale index page. The very
  next run without the flag ground through several minutes of attempts and then
  succeeded, which falsified that: pip's index cache expires, so the retry loop
  gets there on its own. The flag buys minutes per verify job, not correctness.
  It stays the default anyway — a release should not spend its time waiting for
  a cache entry to age out of a runner about to be destroyed, and a retry that
  is really waiting on a local TTL reads like an index outage to whoever is
  watching the log.

### Build

- **Locked dependencies upgraded** (#80). One package actually moved —
  `hypothesis` 6.166.0 → 6.167.1; the rest of the 83-line lock diff is that
  package's wheel-hash table and a reordering of the resolution markers. Worth
  naming because the version is not inert: `@reproduce_failure` blobs are
  stamped with the generating version, so a counterexample pasted from an older
  CI log is read against the new one.

## [0.5.3] — 2026-08-30

A release-pipeline release. Nothing in the runtime changed; everything here is
about the machinery that ships it and the tests that guard it, four of the five
items found by CI failing on work that had nothing to do with them.

### Release

- **`provide-uterm-annotation` is published by the pipeline.** It was uploaded
  by hand once and never added to `release.yml`, so it stopped tracking its
  siblings: they reached 0.5.2 through the pipeline while it sat at 0.5.1 on
  PyPI and had never been uploaded to TestPyPI at all. The gap widened by one
  version every release and would not have closed itself. It requires
  `provide-uterm`, so it joins stage 2 with the other dependents.
- **The release upload no longer fails after doing its work.** 0.5.2 was the
  first release ever to reach `sign-and-release`, and it went red on "asset
  under the same name already exists": `gh-action-sigstore-python` defaults
  `release-signing-artifacts` to true on a release event and had already
  attached all twenty files. `--clobber`, for the same reason `skip-existing`
  is on the PyPI steps — a step that can re-run must not fail on work already
  done.

### Testing and CI

- **The fan-out authorization scenarios are no longer decided by the clock.**
  Nineteen of the twenty test authorization semantics and only
  `total_response_deadline` names a budget, but the rest inherited a 100ms
  default they never asked for. A member whose budget expires is reported in
  `failed_members` by design, so under load an authorized, delivered-to member
  joined the refused one and `current_authorization_revocation` reported
  `[w1, w2]` against an expected `[w2]`. Reproduced by shrinking the number
  rather than waiting for it: 40ms passes, 30ms and 20ms fail verbatim. The
  default moves to 5000 in all four ports.
- **A property test asked whether a glyph appeared, not whether the formatter
  warned.** `format_log_line` appends ` ⚠` only for 5xx, and the nightly deep
  profile eventually generated a URL that *is* that character, so a non-5xx
  line contained it without anything having warned. The warning is a suffix;
  both directions now assert the suffix. The 5xx case was wrong too and simply
  never failed — a URL containing the glyph would have satisfied it even if the
  formatter had stopped appending one.
- **The Go version comes from `go.mod`.** `hostile-client.yml` pinned a literal
  `1.22` while `go.mod` asked for 1.26.6, which was harmless only because
  setup-go v5 left `GOTOOLCHAIN` unset and Go fetched the toolchain anyway.
  v6 sets `GOTOOLCHAIN=local` by design, making the stale pin fatal: the server
  exited at startup. `ci.yml` already read `go.mod` in all five of its
  setup-go steps; this was the last holdout.
- **`scripts/state.sh` reported a stale cron as current.** It asked for
  `mutation-full` with `event=schedule` and so surfaced a nine-day-old red run
  while four dispatched runs of the same perimeter had gone green. That is the
  exact mistake the script exists to prevent. The event filter is now a
  per-workflow decision, and every line prints the trigger that produced it.

## [0.5.2] — 2026-08-29

A flake cycle: three tests that had been failing
intermittently in CI were each root-caused rather than retried, and none of the
three turned out to be timing noise. One was a defect in shipped code. A nightly
profile was also found to have been failing since a refactor eight days earlier,
with nothing anywhere to say so.

### Fixed

- **The human VNC relay reset connections instead of closing them.** Both pumps
  cancelled a shared token when either direction ended, and the pump still
  running is parked on a read — on the client side, a `ws.ReceiveAsync` holding
  that same token. Cancelling it *aborts* the WebSocket rather than closing it,
  which resets the connection: the peer is denied its close handshake and
  anything the transport had not flushed is discarded. The graceful `CloseAsync`
  further down could never run, because by the time it looked the state was
  `Aborted` and its guard skipped it. The relay now announces the close while the
  socket is still alive and cancels only if the peer does not answer inside the
  existing two-second drain. A real VNC client was being reset rather than closed
  at end of session, and could lose the tail of the stream.

### Testing and CI

- **The telnet snapshot wait was a ten-second budget that only ever waited half a
  second.** `drain_for_snapshot_with_text` polls in 0.5s slices so it can
  re-check its own deadline, but it treated a slice that ended without a snapshot
  as end-of-stream and returned. It passed whenever the first slice happened to
  catch a frame and failed when the runner was starved.
- **The C# sequential-budget test decided on arithmetic rather than on the
  deadline.** The second member's collect is clamped to exactly what the first
  left, so the two nested bounds always summed to within one timer tick of the
  budget, and a tick-rounded timer landing early left `RemainingMs` at 1 — enough
  to send a member that should have been skipped. The hub's read now ignores its
  per-read bound, leaving the shared deadline as the only thing that can end it.
  Measured on Windows: 6 failures in 135 before, 0 in 135 after.
- A dispatch-only flake hunt (`ci/csharp_flake_hunt.sh`) repeats one test many
  times per arm on a Windows runner and reports a rate, because a ~4% flake is
  invisible to a single run in either direction. Its first form looped the test
  alone and uninstrumented and reported 0 failures in 400 for *both* arms —
  it reproduced nothing, so it measured nothing. Repeating what actually failed
  — `make cover-batch BATCH=2`, coverlet-instrumented and single-threaded —
  reproduced it at 4.4%, matching the observed CI rate. The conditions were the
  whole story.
- **The memray webhook profile had not run since 2026-08-18.** It stubbed the
  network by assigning to `webhooks.httpx2.AsyncClient`; `b07da1ca` routed
  outbound HTTP through one client factory and webhooks stopped importing httpx2
  at all, so the assignment raised `AttributeError` on every nightly run.
- **A red scheduled CI run is now reported on your next push.**
  `report_red_workflows.sh` excluded CI on the grounds that a push already fails
  on it — true of the jobs a push runs, and false of the ones it does not. The
  scheduled run carries jobs no push executes, so those had no reader at all,
  which is how the memray break sat unnoticed for six days. Failing jobs a push
  would never have run are marked as such. Advisory, and silent when green.
- **External state is now read in the same turn it is reported.** A state claim
  is only true as of the moment it was read, and three wrong answers in one
  session came from the gap: a release run called "never triggered" that fired
  fifteen minutes later, browsers called logged-out four calls after logging in,
  and a scheduled run called green because its one failing job sat at position 31
  of 49 and the jobs API stops at 30. `scripts/state.sh` makes re-reading one
  timestamped call — git position, push *and* scheduled CI with failing jobs, the
  release run, and both package indexes — and encodes those three traps directly.

### Release

- The PyPI publish steps carry `skip-existing: true`, which the TestPyPI steps
  always had. Without it a release re-run reaches PyPI, gets "file already
  exists" and fails the job — and `sign-and-release` needs all three PyPI jobs,
  so the Sigstore bundles, release assets and SLSA provenance became unreachable
  for any version whose files were already up. Nothing is hidden: PyPI refuses to
  replace an existing file either way, so the only change is fatal to no-op.
- **Release verification installed extras-gated packages without their extras.**
  The 0.5.1 run died at `Verify TestPyPI · provide-uterm-platform` with
  `ModuleNotFoundError: No module named 'fastapi'`: `provide.uterm.manager`
  imports fastapi eagerly and fastapi lives behind the `[manager]` extra, so a
  bare install cannot import it. `PackageSpec` now carries `install_extras` and
  the verify step reads the install spec from `scripts/package_metadata.py`
  rather than keeping a second copy of the table in shell. Only platform needs
  one — server and client import cleanly bare, and requesting extras a package
  does not need would have verification exercise a fatter environment than any
  user gets, hiding the next packaging regression instead of catching it.

## [0.5.1] — 2026-08-25

A cross-language hardening cycle. The C# port gained the capability work it was
missing, and a run of gaps turned up where suites existed but nothing invoked
them — several defects were sitting behind gates that had never executed.

### Added

- C# port: the browser-input approval hold path, the tenant-scoped
  graphical-target registry, and snapshot ingest counters.
- Wire-contract drift is now gated across the ports in CI, and the shared
  graphical-targets corpus is executed rather than merely shipped.

### Fixed

- **Approval requests never expired in the C# port.** Nothing was aging them
  out, so a hold could outlive its window.
- C# builds: eight warnings cleared and ratcheted against regression; the
  warning gate now sees analyzer warnings and not only compiler ones; native
  AOT is kept off framework-dependent publishes.
- The capture layer no longer folds a stale-library remedy into the redacted
  value.
- The control decoder is seeded through the buffer it actually drains. (The
  reset in `finish()` that this cycle removed as "unobservable" was put back on
  merge: the error hook runs between it and the `except` clause that repeats
  it, so a caller can see the difference, and a hook that raises escapes the
  handler entirely and would leave the rejected frame's bytes in place.)
- Release-version consistency no longer sweeps a git submodule's `VERSION`
  into this repository's invariant.
- `localStorage` is provided to the app test suite when the runtime's own
  global shadows the one jsdom installs (node >= 24).
- **`connect_async_ws` could block for the whole close timeout.** websockets
  stops reading the transport once its receive queue fills, so a caller that
  read the frame it wanted and then left the context manager stopped consuming
  with frames still queued. The peer's close frame then sat unread and `close()`
  waited on a reply its own paused reader would never collect — ten seconds by
  default. The socket is now drained while it closes: 125 stalls in 600 sessions
  before, none after.

### Testing and CI

- `tests/conformance/` and `tests/scripts/` are wired into CI and the local
  sweep. Both sat outside the default testpaths and were named by no gate, so
  the cross-language API-parity spec and the tooling suite had never run.
- `run_all_tests.py` runs every leg and reports a per-leg summary instead of
  returning on the first failure, which had been hiding every later suite.
- The mutation gate fails on a perimeter file that generates no mutants,
  nineteen allowlist entries for mutants that are in fact killed were dropped,
  and the renumbered `sessions` entries were repaired.
- A fan-out adapter that blows its deadline now reports where it hung.
- The hostile probe no longer charges connection teardown to server latency, and
  its `stop` kills whatever holds the port rather than assuming a pidfile.
- The goldens check no longer fails on a broken pipe it caused itself.

## [0.5.0] — 2026-08-23

A multi-wave security/compliance hardening pass landed during the
`0.5.0` development cycle. Highlights:

### Cross-port hardening (2026-08-01 … 2026-08-23)

- **WebSocket authentication is refused consistently across all three server
  ports.** An unauthenticated socket is answered with 401 rather than 403; Go
  refuses before the upgrade rather than after it; C# refuses anonymous browser
  sockets. The worker socket — the privileged half, which had no security
  probe of its own — is now covered, and `UTERM_TEST_MODE` announces itself
  when it disables websocket auth instead of doing so silently.
- **A browser that is still starting up no longer misses inspect traffic.**
  All three ports hold inspect frames for a connecting browser and replay them
  over a broadcast window, so the frames emitted between socket accept and
  first render are delivered rather than dropped.
- **Approval requests expire (C#).** Nothing was expiring them, so a request
  that was never answered held its slot indefinitely. The browser-input
  approval hold path is ported to match the reference.
- **The control-frame length header has one canonical form.** Every decoder
  validated the field only for membership in the hex alphabet while every
  `is_control_frame` predicate compared it against the canonical lower-case
  spelling, so an uppercase header was a frame to one and terminal data to the
  other — and the predicate is what decides whether a payload is framed at all,
  so a conforming peer emitting `%08X` would have had its control frames
  rendered to the screen as text. Fixed in Python, Go, C# and TypeScript
  together, pinned in the shared fuzz corpus as CCF-REG-0006. Found by the
  weekly exploratory fuzz job, which had been reporting it on fresh seeds for
  a month.
- **The control-frame decoder cannot spin.** The drain loop is bounded, so a
  parse offset that fails to advance rejects the stream instead of looping
  forever inside the caller's read loop. The plain-data scan now jumps to the
  next DLE with a C-level search rather than stepping a byte at a time —
  4096 bytes of terminal output decode in 1.7µs, down from 169µs.
- **Capture reports what it could not deliver**, including when the built
  library is behind its sources, rather than reporting a clean run.
- **Snapshot freshness arithmetic is pinned**, and `/snapshot` no longer
  answers from a cache without saying so.
- **Mutation tooling.** Narrowed runs read their results before the config is
  restored (a 976-mutant run with 456 survivors had been read back as
  `total=0` and passed as clean); a perimeter file that generates no mutants
  fails instead of silently enforcing nothing; a perimeter-wide question is
  dispatched to the chunked workflow instead of timing out; a kill proven by
  one attempt survives a later attempt's timeout; and the Go, C# and
  TypeScript allowlists key on mutation content rather than line coordinates,
  so an edit above an entry no longer invalidates it.
- **Dependencies.** provide-telemetry 0.8.0 on the Python and C# sides with the
  submodule dropped in favour of published packages, a Go toolchain bump
  closing six stdlib advisories, and CF-image pins for undici, brace-expansion,
  ip-address and node-tar (CVE-2026-73566).

### Post-audit hardening (2026-06-02 … 2026-06-06)

A full-codebase internal re-audit plus two external code reviews drove a focused
remediation pass; every actionable finding is closed.

- **Cloudflare DO credential-stripping (critical).** `update_kv_session` is now
  read-modify-write, so the 60 s status heartbeat no longer null-outs the worker/
  share/control token hashes — tunnel/share/control auth survives every worker
  connect (`cloudflare/state/registry.py`).
- **Native capture builds on Linux (critical).** `capture_disable()` moved to the
  shared section so the `-Werror` Linux build compiles (`native/capture/capture.c`).
- **Telnet IAC subnegotiation-overflow leak.** An oversized telnet subnegotiation
  (past the 4 KB cap) no longer drops out of SB-parsing mode mid-stream, so its
  tail can't leak into the cleaned application data (`gateway/_iac_negotiate.py`).
- **DO webhook delivery offloaded off the broadcast critical path.** A slow or
  blackholed webhook URL can no longer stall a Durable Object's PTY stream:
  delivery runs as a bounded, `asyncio.wait_for`-timed background task
  (`cloudflare/do/_webhooks.py`, `do/session_runtime/io.py`).
- **CaptureConnector stdin forwarding is non-blocking.** `_forward_stdin` uses an
  asyncio Unix stream instead of a blocking `socket.sendall`
  (`pty/capture_connector.py`).
- **Lows L1–L7** all fixed: gateway token-file TOCTOU (atomic 0600 create), CF
  webhook-pattern ReDoS cap, hijack approval-timer leak on dispose, PTY
  `handle_input` `os.write` OSError guard, annotation cross-boundary carry, and
  `pty/connector.py` mutation-pragma hygiene (killable codec/buffer mutants now
  killed; genuine equivalents documented in `mutation_equivalents.toml`).

### Security

- **Tamper-evident WORM audit chain.** `server/audit_chain.py` writes a
  sha256 hash-chain (genesis-anchored, durable head + anti-rollback) over
  audit events, verifiable post-fact via the `uterm audit verify <path>`
  CLI subcommand (`cli/audit.py`). The optional HMAC/ed25519 signing tier
  remains a deferred enterprise spec; the shipped chain is sha256-only.
- **Connector-egress SSRF guard.** Session creation/update now flow through
  a `SessionRegistry` chokepoint (`assert_session_egress_allowed`,
  `server/egress.py`) that can block private/loopback/cloud-metadata
  targets (including IPv4-mapped/NAT64/6to4 IPv6 forms), gated on
  `security.block_private_connector_targets` (default `False`). The same
  guard covers the PAM relay and webhook destinations.
- **Webhook-IdP response integrity.** `WebhookIdentityProvider` verifies the
  IdP response HMAC signature by default
  (`auth.webhook_idp_require_signed_response`, default `True`; fails closed
  at config-load if no secret is configured) and adds replay protection
  (bounded replay cache + optional response-nonce binding via
  `auth.webhook_idp_require_response_nonce`).
- **Per-agent manager worker tokens.** The External Management Tier can bind
  worker tokens to their `agent_id` (`enforce_per_agent_worker_token`,
  default `False`) and constrains self-reported register fields to block
  worker-token privilege escalation on `/register`.
- **Default recording redaction.** A built-in secret-redaction ruleset
  (AWS keys, GitHub/Slack tokens, JWTs, etc.) ships in
  `bridge/hub/redaction_defaults.py` and is enabled by default via
  `recording.redact_sensitive=True`; operators opt out explicitly.
- **Transport / file-permission hardening.** Recording files are created
  0o600 with TOCTOU-safe open flags; telnet/SSH/WS connectors validate the
  post-connect peer IP (DNS-rebind mitigation); `WebSocketTransport` is
  hardened for the `websockets` 16.x API. The PAM-notify and capture
  unix-domain sockets now set a restrictive umask **before** bind, so they
  are created 0o600 with no permission window (was bind-then-`chmod`).
- **Code-review remediation (2026-06-02 bridge/transport/platform/MCP review).**
  - **Hijack acquire no longer holds the global hub lock across worker I/O.**
    `try_acquire_rest` reserved the slot under `TermHub._lock` and sent the
    worker-pause frame *while holding it*, so one backpressured worker could
    stall every hub operation (an availability hazard). It now reserves
    (`hijack_pending`), sends the pause lock-free, then finalises under the
    lock (`bridge/hub/lease.py`).
  - **MCP regex ReDoS guard.** User/LLM-supplied patterns for
    `session_watch`/`session_subscribe` are screened for catastrophic-
    backtracking constructs before `re.compile`, and `session_watch` now
    clamps `max_events` like `session_subscribe` (`ai/patterns.py`,
    `ai/server_impl.py`).
  - **Atomic capture framing.** The native interposer (`capture.c`) emits
    each frame's header+payload in a single syscall, closing a
    multi-threaded framing-corruption race on the shared capture fd.
  - **Annotation fallback no longer leaks matches.** A rule whose
    `description_template` fails to format falls back to a label-only
    description, never embedding the raw regex match (defense-in-depth
    against a misconfigured rule leaking a matched secret to telemetry).

### Reliability / performance

- **Concurrent browser broadcast.** `MessageRouter.broadcast` fans out the
  per-browser sends with `asyncio.gather` (roles pre-resolved to avoid a
  redaction-cache race) instead of awaiting each in series, so one slow
  viewer no longer delays the rest (`bridge/hub/router_impl.py`).

### Testing / CI

- **Resource-exhaustion (hostile-client) workflow** —
  `.github/workflows/hostile-client.yml` runs burst, oversized-frame, and
  slow-loris probes.
- **`/readyz` readiness gate** added alongside the existing health/liveness
  probes for orchestrator integration.
- **Hostile-client probe asserts _survival_, not connection-success.** The
  burst / oversized-frame / slow-loris probes (`scripts/hostile_profile.py`)
  now classify each attempt (refused / completed / hung / error) and pass
  when the server stays healthy and refuses or bounds every attempt — the
  correct signal against the fail-closed auth posture (an unauthenticated WS
  connect refused at the 403 boundary is healthy, not a failure). The
  auth-gated probes flag a _completed_ unauthenticated handshake as an auth
  bypass (`--require-refused`).
- **Deterministic CI.** De-flaked the worker-disconnect frame-ordering tests
  (two racing broadcast tasks → assert on frame membership, not arrival
  order, in both the core and server test copies) and replaced the PTY
  throughput test's hardcoded fps target with a regression floor. Several
  `connection.py` and `lease.py` `async with` exit-arcs carry
  `# pragma: no branch` — a coverage.py-on-Python-3.11 arc-attribution
  quirk, not an untested branch.
- **Mutation perimeter — lease.py + models.py at killed==100.** The
  two-phase hijack reserve is pinned by a dedicated kill suite (lock-free
  during send; reservation/rollback on failure, cancellation, vanished or
  superseded worker). Editing `models.py` surfaced `_safe_int`/`_safe_float`
  as latently uncovered in the perimeter ("enumerated ≠ enforced"); a
  focused kill suite now covers them. Both files: 521/521 mutants killed.

### Build / dependencies

- **All Python + JS/TS dependencies upgraded to latest** and re-locked
  (`uv.lock` / `package-lock.json`): includes `provide-telemetry` 0.4.7,
  Starlette 1.2.x, Pydantic 2.13.x, `websockets` 16.x, Ruff 0.15.x, Vite 8.x.
- **Single-source Node toolchain.** `.nvmrc` pins the Node major; CI and both
  Dockerfiles read it (`node-version-file` / `ARG NODE_IMAGE`) so they cannot
  drift; root `package.json` declares `engines`.
- **Multi-stage container images.** `docker/Dockerfile.server` and
  `docker/Dockerfile.cf` build the browser UI in-image (frontend assets are
  no longer committed) and strip build tooling from the runtime images so the
  Trivy HIGH/CRITICAL gate passes on both. `container-scan.yml` now scans the
  Cloudflare image as well, and Dependabot covers the npm + docker ecosystems
  alongside pip + github-actions.
- **DRY transport sessions.** `telnet_session.py` and `ws_session.py` share a
  `TransportSession` base (`provide/uterm/transport_session.py`);
  `TelnetTransport` now explicitly implements the `ConnectionTransport` ABC.

### Breaking Changes

- **WebSocket origin default-deny.** `server.allowed_origins=[]` (the default) now
  rejects cross-origin browser WS upgrades with code 4403. Same-origin browsers
  are auto-permitted; non-browser clients (no `Origin` header) pass through as
  before. Operators relying on the previously-permissive empty default must
  set `allowed_origins=["*"]` explicitly. (See review item #1, fix `5c819fe`
  + same-origin softening `91af35f`.)
- **Tunnel-token storage schema.** `app.state.uterm_tunnel_tokens[*]` and CF KV
  `session:<tid>` entries now hold `worker_token_hash` / `share_token_hash` /
  `control_token_hash` (BLAKE2b digests) instead of raw bearer tokens. Plain
  tokens leave the create/rotate API exactly once in the JSON response and
  never return to in-process or KV state. Existing KV entries written under
  the old `*_token` schema will not authenticate after upgrade — rekey by
  POSTing `/api/tunnels/{id}/tokens/rotate`.
- **Bridge protocol-version negotiation.** Worker `worker_hello` and server
  `hello` frames now carry a `protocol: {min, max, preferred}` block;
  mismatched ranges close the WS with code 1002 + a structured error frame.
  Legacy `protocol_version: int` is accepted as `{min=v, max=v}`. Workers
  that send no protocol field at all default to `{min=1, max=1}`.

### Security

- **HTTP-intercept header denylist.** Operator-supplied headers in the
  `http_action` modify decision are filtered against a denylist (Authorization,
  Cookie, Host, Content-Length, Transfer-Encoding, X-Forwarded-*, Forwarded,
  RFC 7230 hop-by-hop). Closes auth-hijack / IP-spoof / HTTP-smuggling vectors.
- **JWT secret minimum entropy.** `worker_bearer_token` and HS\* JWT secrets
  shorter than 32 characters are rejected in production-like configs
  (`require_jwt_in_production=true` or non-loopback bind). PEM-encoded
  asymmetric public keys are exempt.
- **Control-frame JSON depth bound.** `ControlChannelDecoder` rejects payloads
  nested deeper than `max_frame_depth` (default 32) to prevent stack/CPU DoS
  from deeply-nested `[[[…]]]` payloads under the 1 MB size cap.
- **Non-input control-frame rate-limit.** Browser WS handlers now have a
  separate `browser_control_rate_limit_per_sec` (default 10/s) budget for
  hijack_request / presence_update / resume / queued_input / control_request
  frames so a hostile browser can't flood the hub even when input rate
  limits are sized for legitimate typing.

### Architecture

- **Pluggable Authorization Service:** Refactored `AuthorizationService` into an async, protocol-based gateway. Supports `LocalAuthorizationProvider` (AGPL default) and `WebhookAuthorizationProvider` (managed integration).
- **Extensible Policy Gates:** Introduced `PolicyGate` (Terminal Hub) and `AgentSpawnPolicyGate` (Agent Manager) to intercept real-time input and process spawning.
- **Standardized Telemetry (DAS):** Instrumented core components with the `provide-telemetry` Domain-Action-Status (DAS) schema for high-fidelity structured logging.
- **Node Discovery:** Implemented background heartbeat for automated Node registration with external External Management Tiers.
- **Legacy Cleanup:** Purged 3,000+ lines of legacy vanilla JavaScript frontend; Node now strictly serves the React/Vite dashboard. Simplified API key auth by removing role-marker scope shorthand.
- **`HijackLease` value object.** Wraps the three hijack-ownership fields on
  `WorkerTermState` with an explicit state-machine (idle / dashboard-active
  / REST-active / expired) and `expire(now)` semantics. Backwards-compatible:
  the direct fields still work, but new code should prefer `state.lease`.
- **Durability warning escalation.** Process-local control-plane state on a
  multi-replica orchestrator (Kubernetes, Cloud Run, Azure App Service, AWS
  ECS, Fly.io detected via env vars) now emits an ERROR-level startup log,
  not just an INFO note. Single-replica deployments unchanged.

### Detection

- **`PromptDetector(strict=True)`** raises `DetectorPatternCompileError` on
  any pattern-compile failure instead of silently degrading detection.
  Default `strict=False` keeps the old behaviour. A new `compile_failures`
  property exposes the skipped-pattern list for operator introspection.

### Frontend

- **`presence-bar`, `terminal.ts` a11y**: every toggle button has an
  `aria-label`; settings panel got `role="dialog"`; the status dot's
  `aria-label` updates with connection state; non-color status text added.
- **API + WS boundary validation.** `packages/provide-uterm-app/src/api/
  validators.ts` replaces several `as any` / `as unknown as T` casts in
  `sessions.ts` and `useInspectWs.ts` with runtime shape checks.
- **`hijack.ts` decomposition.** Pure HTML/approval helpers extracted into
  `hijack-ui.ts` and `hijack-approval.ts`; the container class stays.

### Demos

- **Tunnel demo rewritten** to exercise the actual share/control URL flow
  instead of requiring `wrangler dev`. Records two simultaneous browsers
  (control_url for operator role, share_url for viewer role) against an
  in-process echo worker streaming ANSI through `/tunnel/{id}`.
- **`demo_grid` added to the highlight reel** (15 clips total).
- **`reel.py` cache fix** — `_PRIMARY_KEY` default was `"mp4"` which
  produced a literal `mp4_trim.mp4` lookup that never matched any real
  file. Single-browser demos now actually hit the cache on subsequent
  rebuilds (15-second rebuilds vs ~13-minute re-recordings).
- **Manifest builder honours `PRIMARY_VIDEO`** per recorder, so
  multi-browser demos (hijack/deckmux/fleet/fanout) point to their
  actual mp4 (`operator_trim.mp4`, `composite_trim.mp4`, `grid_trim.mp4`)
  instead of silently downgrading to cast-only.

### Tooling / CI

- **mypy + ty in CI.** Promoted from pre-commit `manual` stage to a CI
  quality job (mypy strict on core; mypy + ty informational on the rest
  pending the known cross-file resolution gap in `ty 0.0.19`).
- **CI inline-script extraction.** `ci/prepare_mutation_args.sh` +
  `ci/typecheck.sh` replace multi-line `run:` blocks in `ci.yml` per the
  3-line policy.
- **Hypothesis property tests** for the control-channel codec and
  detection engine.
- **`bridge/contracts.py` added to mutmut `paths_to_mutate`** — the
  `negotiate_protocol_version` boundary is now mutation-covered on full
  gate runs. The server-side files (`bridge/models.py`,
  `tunnel/token_hash.py`, `tunnel/intercept.py`) are now also in the
  perimeter (`[tool.mutmut].paths_to_mutate`), reached via the
  `src/provide/uterm/server` symlink so derived mutant module names bind
  to `provide.uterm.server...`; matching mutmut suites
  (`test_hijack_lease.py`, `test_token_hash.py`, `test_intercept_gate.py`)
  are enumerated in `tests_dir`. The earlier cross-package namespace
  collision is resolved.

## [0.4.0] — 2026-04-08

### Architecture

- **Monorepo split** into 7 focused packages: `provide-uterm` (core),
  `provide-uterm-server`, `provide-uterm-client`, `provide-uterm-platform`,
  `provide-uterm-cloudflare`, `provide-uterm-frontend`, `provide-uterm-app`.
- Namespace packaging: all packages share `provide.uterm.*` with symlinked
  source directories for development and independent PyPI distribution.

### Features

- **Character-level input filters** for BBS/telnet sessions (`consume_iac`,
  `consume_escape`) — silent IAC/ANSI discard during interactive input.
- **CF WebSocket transport adapters** (`CFWebSocketStreamReader`,
  `CFWebSocketStreamWriter`) — event-based CF Workers WebSocket ↔ asyncio
  StreamReader/StreamWriter bridge for session handlers.
- **TelnetSession enhancements** — `screen_change_seq()`,
  `wait_for_screen_change()`, public `host`/`port` attributes.
- **HTTP inspect/intercept** Playwright E2E tests (5 scenarios).
- **43 new E2E stress tests** covering chaos cascades, race conditions, fleet
  management, multi-browser hijack, broadcast storms, and session isolation.

### Resilience Hardening

- **Control channel buffer overflow protection** — configurable `max_buffer_bytes`
  (default 10 MB) prevents OOM from malformed streams.
- **Monotonic lease timing** — all internal lease/timeout comparisons use
  `time.monotonic()`, eliminating clock-skew corruption. Wall-clock `time.time()`
  reserved for user-facing timestamps only.
- **WebSocket idle timeouts** — configurable `ws_idle_timeout_s` (default 300 s)
  on both worker and browser connections prevents resource exhaustion from stale
  WebSockets.
- **EventBus sentinel guarantee** — nuclear fallback path ensures subscriber
  disconnect sentinels are always delivered, even under extreme queue pressure.
- **EventBus subscriber limits** — `max_subscribers_per_worker` (default 100)
  prevents unbounded subscription growth.
- **Graceful shutdown** — `hub.shutdown()` cancels and awaits all background
  tasks; wired into FastAPI lifespan `finally` block.
- **Debug logging in suppress blocks** — all `suppress(Exception)` blocks in
  WebSocket routes now log at DEBUG level for post-mortem diagnosis.
- **Zombie reaping in PTYConnector** — `stop()` guarantees process cleanup to
  prevent leaked child processes.

### Bug Fixes

- **Open-mode resume leak** — hijack state no longer leaks across resume tokens
  when sessions are in open input mode.
- **Rate-limit evaluation order** — global rate limits are now checked before
  per-route limits, preventing bypass via route-specific endpoints.
- **Transactional mode changes** — input mode switches are atomic with respect
  to concurrent hijack operations.
- **Tunnel reapability** — stopped tunnel sessions are now properly eligible
  for cleanup by the sweep task.
- **CF wall-clock API responses** — Cloudflare API responses use wall-clock
  timestamps (converted from internal monotonic) for consistency with browser
  expectations.

### Testing

- **100% branch + line coverage** enforced across `provide-uterm`,
  `provide-uterm-server`, and `provide-uterm-cloudflare`.
- **100% mutation kill rate** via mutmut with `--changed-only` gate.
- **7,500+ tests** across the monorepo (unit, integration, E2E, Playwright).
- **Test ordering stability** — playwright tests always run last regardless
  of collection order, preventing asyncio state corruption in combined suites.
- **SRI integrity tests** with graceful skip when frontend build artifacts
  are absent.

### Developer Experience

- Docker Compose for local development (FastAPI + CF Worker).
- Pre-commit hooks: ruff, mypy, bandit, biome, vitest, reuse (SPDX), codespell.
- Mutation testing gate in CI (`scripts/run_mutation_gate.py`).
- Quality gate script (`scripts/run_pytest_gate.py`).

## [0.3.0] — 2026-02-15

Initial public release with core terminal session management, bridge hub,
hijack leasing, recording, replay, AI/MCP integration, and Cloudflare Workers
support.
