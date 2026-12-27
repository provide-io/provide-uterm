<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Test client and server interoperability

[Testing guide](../../docs/TESTING.md) / [Compare servers](../../docs/protocol-matrix.md) / [Driver protocol](PROTOCOL.md)

The full matrix covers **300 cells** over local sockets. To verify a complete
run, check the total and look for zero failures, errors, unsupported cases
and missing runs. A filtered run can pass with a much smaller total.

- **250 client/server cells** cover all 25 language pairs. Each pair runs
  [ten scenarios](scenarios/) for health, authorization, errors, session state,
  step references, lease acquisition and refusal, rate limits, opening a held
  session and fan-out admission.
- **50 hosting cells** cover ten [connector cases](hosting.json) per server.
  The harness plays the browser. These cases exercise actual terminal I/O.

## Running it

From the repository root, activate the project Python environment and install
the workspace dependencies. The other drivers need Go, the .NET SDK, Node
and a compiled Rust binary. The [registry](harness/registry.py) lists the paths.

```bash
# Build the Rust driver at the path the harness expects
make -C packages/provide-uterm-rust build-live-driver

# Check available drivers
PYTHONPATH=conformance/live python conformance/live/harness --list-drivers

# the whole matrix
PYTHONPATH=conformance/live python conformance/live/harness

# one scenario, one server language
PYTHONPATH=conformance/live python conformance/live/harness --scenario 002_session_authz --servers python
```

It exits non-zero when any cell failed or errored, and when something was not
run: a language whose driver is not built, or a scenario that no client could run
on a server. Whoever cannot build a language leaves it out by name, with
`--servers` and `--clients` and those that are wanted.

## A session of every connector type

The hosting cases exercise the server behind each session. For a normal
connection the harness checks the following sequence.

1. Create a session over REST with a local peer on a free port, a program
   or a capture shim.
2. Open a browser socket and check the greeting.
3. Wait through a read timeout, then type and verify the response.
4. Send an accented character, a wide character and an emoji. Check the bytes
   at the peer and the display when characters arrive whole or split.
5. Join with a second browser. Compare the initial screen and recording
   with the first browser's output.
6. End the peer and verify the final output and session state.
7. Restart the session while keeping the first browser connected.
8. Delete the session and verify that the browser receives the notification.

Hosted SSH uses `connector_config.encoding` for both input and output.
The default is `"utf-8"`. With `"cp437"`, SSH uses code page 437 like Telnet
and sends `?` for each character outside that code page. The `hosting_ssh`
and `hosting_ssh_cp437` cases check both the text viewers see (`shows`)
and the exact bytes the upstream receives (`hears`).

In `hosting_telnet_late` nobody listens at the address for the first second, and
the session has to come to it all the same. `hosting_ssh_revoked` is the other way round: the server's key is in
`known_hosts`, and revoked there for every host. No session comes of it, its
error says why, and the other side is told no user name.

The harness is the browser in all of them. `hosting.json` is the contract. Every
server hosts every type, except where the type names the server under
`not_hosted` and says why. Such a cell is printed as `unsupported` with that
reason. It is red when the server does not refuse the session, so a reason goes
when it is no longer true. A type that a server lacks and that is not named is red.

```bash
PYTHONPATH=conformance/live python conformance/live/harness --scenario hosting_ssh --servers go
```

## Layout

| Path | Purpose |
|------|---------|
| `PROTOCOL.md` | The driver protocol. Normative — a driver implements this. |
| `schema/scenario.schema.json` | What a scenario may say |
| `schema/result.schema.json` | What a driver reports back |
| `scenarios/*.json` | The contract itself: steps, and what must hold |
| `hosting.json` | What a server shows of a session of each connector type, and who does not host it |
| `harness/` | Loading, running, judging, comparing, printing |
| `drivers/python/` | The reference driver |

Other languages' drivers live with their package, because they are built by
that package's toolchain: `packages/provide-uterm-go/cmd/uterm-live-driver`,
`packages/provide-uterm-ts/bin/uterm-conformance.mjs`, the C# live driver
project, and `packages/provide-uterm-rust/src/livedriver`, whose binary has to be
built first: `make -C packages/provide-uterm-rust build-live-driver`.

## The two things a cell is held to

A cell — one client language, one server language, one scenario — passes when
both hold:

1. **Every expectation the scenario wrote down.** These are evaluated by the
   harness, never by a driver, so five languages cannot disagree about what an
   expectation *means* — only about what their server did.
2. **Agreement with the reference cell.** What this cell observed must match
   what the Python-client-on-Python-server cell observed, field for field.

The second is what earns the matrix its keep. A scenario can only assert what
somebody thought to assert; agreement catches the fields nobody thought about,
and that is where parity actually drifts. A field that legitimately differs
between runs — a clock, a generated id — is named by the scenario in a step's
`volatile` list, so what is tolerated is written down rather than guessed at.

## Capabilities, and never skipping silently

A scenario may require capabilities (`"requires": ["hijack.rest"]`). The
harness checks the selected client's registered static capabilities and the
running server's announced capabilities before launching the client, then
validates the capabilities returned by the client as well. A missing capability
produces an explicit `unsupported` cell rather than a silent skip. A driver that
is not built is printed too, with the reason.

Report the commit, filters and full result counts together. A successful
single-server run covers only the selected server.
