# Recording storage across the five servers

[Documentation](../README.md) / [Compare servers](../protocol-matrix.md) / [Data handling](recording-data-handling.md)

Choose a store with `recording.store_type`. All five hosted servers support
local JSONL files, memory and a null store. Rust, Python, Go and TypeScript
also support a webhook store. C# refuses that setting at startup.

- **Operating a server?** Start with [retention and sensitive data](recording-data-handling.md)
  and [what happens when a session ID is reused](#session-instances).
- **Reading a recording?** See the [HTTP routes](#recording-routes)
  and [paging rules](#query-results).
- **Embedding a store?** Compare [SDK methods](#methods) and [implementations](#source-locations).

## Architecture

### Where the store sits

```mermaid
flowchart LR
  subgraph clients [Clients]
    OP[Operator / script / demo]
  end

  subgraph hub [Session host]
    H[TermHub / session path]
    L[SessionLogger / hooks]
  end

  subgraph store [RecordingStore implementations]
    LF[LocalFile — JSONL]
    IM[InMemory]
    NL[Null]
    WH[Webhook / custom]
  end

  OP -->|start / append / query| store
  H --> L --> store
  LF -->|session_id.jsonl| DISK[(disk)]
```

### Lifecycle (all languages)

```mermaid
sequenceDiagram
  participant App
  participant Store as RecordingStore
  participant Disk as JSONL file optional

  App->>Store: start_session(id, metadata)
  Note over Store: writes log_start
  loop activity
    App->>Store: append_events(id, events[])
    Note over Store: snapshots / read / write / …
  end
  App->>Store: end_session(id)
  Note over Store: writes log_stop, flush/close
  App->>Store: recording_meta / get_entries / get_path
  Store-->>App: meta, page of events, path or empty
  Store-.->Disk: LocalFile only
```

## Store contract

### Methods

| Operation | Rust | Python | Go | C# | TypeScript |
|---|---|---|---|---|---|
| Start | `start_session` | `start_session` | `StartSession` | `StartSessionAsync` | `startSession` |
| Append batch | `append_events` | `append_events` | `AppendEvents` | `AppendEventsAsync` | `appendEvents` |
| End | `end_session` | `end_session` | `EndSession` | `EndSessionAsync` | `endSession` |
| Metadata | `recording_meta` | `recording_meta` | `RecordingMeta` | `RecordingMetaAsync` | `recordingMeta` |
| Query | `get_entries` | `get_entries` | `GetEntries` | `GetEntriesAsync` | `getEntries` |
| Path | `get_path` | `get_path` | `GetPath` | `GetPathAsync` | `getPath` |
| Retire | `retire_session` | `retire_session` | `RetireSession` | `RetireSessionAsync` | `retireSession` |

For a store without a local path, Rust returns `None`, Python returns `None`,
Go and C# return an empty string and TypeScript returns `null`.
See [session instances](#session-instances) for optional retirement hooks.

### Query results

| Input | Behavior |
|-------|----------|
| `limit` omitted / default | **200** |
| `limit == 0` | **200** (explicit zero is not “clamp to 1”) |
| `limit` other | clamp to **1..500** |
| `offset is None` / null | **tail**: last `limit` matching events |
| `offset >= 0` | skip that many matches, then take `limit` |
| `offset < 0` | skip **nothing** (treat as 0) |
| `event` set | only rows with `event` field equal to filter |
| Missing session / file | empty list, not an error |

### Event model (JSONL line)

Minimum keys on each line:

```json
{"ts": 1710000000.0, "event": "snapshot", "data": {"screen": "…", "seq": 0}, "session_id": "demo"}
```

Lifecycle events written by the store:

| `event` | When |
|---------|------|
| `log_start` | `start_session` |
| `log_stop` | `end_session` |

### Session instances

A session id does not name one session forever. A PAM capture session was named
after the pid of the login's `sshd-session` process, and pids are reused; any
session can be deleted and its id created again. Recording reads are authorized
against whichever session holds the id **now**, so a store that kept appending
to `{session_id}.jsonl` handed a new session every earlier holder's entries
(terminal I/O, keystrokes included) for the whole retention period.

`start_session` therefore takes an optional **instance** in its metadata
(`metadata["instance"]`, a non-empty string; the key is Python
`RECORDING_INSTANCE_KEY`, Go `recording.InstanceKey`, TypeScript
`RECORDING_INSTANCE_KEY`, C# `RecordingInstance.Key`, Rust
`recording::INSTANCE_KEY`):

| Recording already held for the id | `metadata.instance` | Result |
|------------------------------------|---------------------|--------|
| none | any | fresh recording |
| started by the same instance | same | **continue** it (a reconnect) |
| started by another instance, or by none, or unreadable | any | **fresh** recording |
| any | absent | **fresh** recording |

The start rule alone is lazy: it runs only when the new holder starts
recording, and reads (`recording_meta` / `get_entries` / `get_path`) have no
instance to check. So the id's previous recording is also **retired eagerly**,
whenever a session goes away or arrives:

| Server | Create | Delete |
|---|---|---|
| Rust | [Session registry](../../packages/provide-uterm-rust/src/cli/sessions/mod.rs) | [Lifecycle cleanup](../../packages/provide-uterm-rust/src/cli/sessions/lifecycle.rs) |
| Python | `create_session` | `delete_session` |
| Go | `CreateSession` | `DeleteSession` |
| C# | `POST /api/sessions` | `DELETE /api/sessions/{id}` or bulk delete |
| TypeScript | [Session lifecycle](../../packages/provide-uterm-ts/src/server/session-lifecycle.ts) → `create` | `remove` |

A delete first stops the session (Python: `runtime.stop()`; Go: bridge
detached, unclosed recording settled, connector stopped; C#: `EndSessionAsync`
under the write gate), so its last flush and `log_stop` land in **its own**
recording, then retires that recording. A create retires anything left under
the id (a session from before a restart, a store that kept one) before the
session becomes visible. In both cases the id is **reserved** until the work is
done, so a new session can neither be served the old recording nor receive the
old one's late writes. A create for a reserved id **waits** (up to 15 s) for the
reservation to clear and then answers as usual -- a tty-named PAM id is reused
by the next login on that tty, and the relay retries an open, so "already
exists" must stay "already exists"; only a teardown that outlasts the wait is
refused (`409 session is being deleted`). The teardown's stop is bounded at
10 s (Python `runtime.stop()`, Go bridge/settle/connector stop, C# the write
gate and final `EndSessionAsync`): past it the server logs
`session_removal_stop_timed_out` and retires and releases anyway, so a hung
stop cannot hold an id forever. What such a stop still writes is kept out of
the next holder's recording: Go retires the session's recorder on timeout, so
its batch writer drops everything queued and every later start, append and end
(only a store call already in flight completes); C# re-checks after every await
of a write that the id still names the session definition it started for, and
otherwise retires the id's recording again and drops the write; Python cancels
the stop. A reservation is released however its holder ends -- cancelled
(Python releases synchronously in a `finally`) or panicking (Go releases by
`defer` without re-taking a lock it may already hold). A configured session keeps its recording across restarts
until it starts recording again (same definition, same owner); the start rule
then retires it.

Retiring is a store operation, optional so stores written before it still work
(they keep only the start rule): Python `retire_session` (called through
`retire_recording`, which skips a store without it), Go `recording.Retirer` /
`recording.Retire`, TypeScript `retireSession?` / `retireRecording`, C#
`IRecordingStore.RetireSessionAsync` (default: no-op), Rust
`Store::retire_session` (default: no-op) / `recording::retire`. The file store **moves
the recording aside** (closing any open handle first, without a `log_stop`), the
in-memory store drops it, the webhook store posts a `"retire"` action.

A moved-aside recording is renamed to `{session_id}.{unix_ns}-{8 hex}.jsonl`.
That keeps it on disk for the retention sweep (which ages out `*.jsonl` by
mtime, and a rename keeps the mtime and the 0600 mode) while **no session can be
served it**: a session can only be created or configured with an id matching
`^[\w-]+$` (C#: `^[A-Za-z0-9_-]+$`) that holds no number other than digits (`²`, `½`), so no session's `{session_id}.jsonl`
contains the `.` a retired name has before `.jsonl`; and recording reads are
only answered for a session that exists. Session ids are capped at **200 UTF-8
bytes** in every port (Python `MAX_SESSION_ID_BYTES`, Go
`serverconfig.MaxSessionIDBytes`, TypeScript `MAX_SESSION_ID_BYTES`, C#
`UtermServer.MaxSessionIdBytes`, Rust `recording::MAX_SESSION_ID_BYTES`), so both `<id>.jsonl` and its retired name (35
bytes longer) fit a 255-byte filename and every recording can be retired.

The file store's start rule reads the `instance` in the recording's first line
(its `log_start`), without following a symlink. The in-memory store keeps the
instance alongside the events. A handle a previous start left open is closed
before the decision is made.

Hosted sessions name themselves: each Python `HostedSessionRuntime`, Go
`sessionRecorder` and TypeScript `SessionRecording` draws a random instance when
it is created and hands it to its `SessionLogger` (`instance=` / `Instance` /
`instance`; C# `SessionLoggerOptions.Instance`). One runtime opens a recording
per worker connection, so its reconnects continue one recording; a later session
reusing the id has a new runtime and starts its own. The C# server records
straight from its routes (operator and detector annotations): its first write
for a session starts the recording under an instance drawn for that session, and
a session that has been deleted writes nothing more. A server restart creates
new runtimes, so a long-lived configured session starts a fresh recording after
a restart; the previous one is retired, not lost.

The webhook store forwards the metadata, `instance` included, and the
`"retire"` action; a webhook backend must apply the same rules.

PAM ids were made unique per login as well (`pam-<user>-capture-<pid>-<start>`,
where `<start>` is the process start time from `/proc/<pid>/stat`), so the
store rules are the backstop, not the only guard.

Application/demo events commonly use `snapshot`, `read`, `write`, etc. under
`event` + structured `data` (including optional full `screen` text for replay).

### Local file store

| Behavior | All languages |
|----------|----------------|
| Path | `{directory}/{session_id}.jsonl` |
| Format | one JSON object per line |
| Open | secure append (owner-only; refuse symlink) |
| Another instance's recording at start, or the session deleted / its id created | renamed aside to `{session_id}.{unix_ns}-{hex}.jsonl`, served to nobody (see [Session instances](#session-instances)) |
| Malformed lines on read | skipped |
| Missing file | `exists=false`, empty entries, no path |

## Source locations

| Language | Implementation |
|----------|----------------|
| Python | [`recording.py`](../../packages/provide-uterm/src/provide/uterm/recording.py) |
| Go | [`recording`](../../packages/provide-uterm-go/recording) |
| TypeScript | [`stores.ts`](../../packages/provide-uterm-ts/src/recording/stores.ts) |
| C# | [`Recording`](../../packages/provide-uterm-csharp/src/Provide.Uterm/Recording) |
| Rust | [`recording`](../../packages/provide-uterm-rust/src/recording) |

## Demo matrix (asciinema)

Library demos that append **screen snapshots** and print JSONL samples:

| Lang | Program | Cast |
|------|---------|------|
| Python | `scripts/demos/recording_matrix/demo_python.py` | `demo/recording/python/terminal.cast` |
| Go | [`demo-recording`](../../packages/provide-uterm-go/cmd/demo-recording) | `demo/recording/go/terminal.cast` |
| C# | [`RecordingDemo`](../../packages/provide-uterm-csharp/cmd/RecordingDemo) | `demo/recording/csharp/terminal.cast` |

Re-record:

```bash
uv run python -m scripts.demos.record_recording_matrix
```

The library demos cover Python, Go and C#. See the [HTTP contract tests](#test-the-http-contract) for Rust and TypeScript.

See [demo/recording/README.md](../../demo/recording/README.md).

## Recording routes

All five hosted servers expose these routes. Downloads require a local file.

| Method | Path | Capability |
|--------|------|------------|
| `POST` | `/api/sessions/{id}/annotate` | `session.control.update` |
| `GET` | `/api/sessions/{id}/recording` | `session.recording.read` |
| `GET` | `/api/sessions/{id}/recording/entries` | `session.recording.read` |
| `GET` | `/api/sessions/{id}/recording/download` | `session.recording.read` (+ path confinement under `recording.directory`) |

| Language | Registration | Store integration |
|----------|--------------|-----------|
| Python | [Session routes](../../packages/provide-uterm-server/src/provide/uterm/server/routes/sessions.py) | session registry / logger → store |
| Go | [Recording routes](../../packages/provide-uterm-go/server/server_recording.go) and [annotations](../../packages/provide-uterm-go/server/routes_sessions_control.go) | `Deps.Recording` |
| C# | [Recording routes](../../packages/provide-uterm-csharp/src/Provide.Uterm/Server/UtermServer.Recording.cs) | `ServerDeps.Recording` / `ServerFactory.BuildRecordingStore` |
| Rust | [Recording routes](../../packages/provide-uterm-rust/src/server/routes_admin/recording.rs) and [annotations](../../packages/provide-uterm-rust/src/server/routes_sessions/control.rs) | `ServerBuilder::recording` |
| TypeScript | [Recording routes](../../packages/provide-uterm-ts/src/server/recording-routes.ts) and [annotations](../../packages/provide-uterm-ts/src/server/session-routes.ts) | `app.recordings.recordingStore` |

### HTTP demos (in-process server)

```bash
# Go
(cd packages/provide-uterm-go && go run ./cmd/demo-recording-http)

# C#
dotnet run --project packages/provide-uterm-csharp/cmd/RecordingHttpDemo -c Release
```

These seed a `LocalFileStore`, bind loopback, and hit annotate + meta/entries/download
(the same contract as `scripts/demos/record_recording.py` without the browser stack).

## Test the HTTP contract

The [TypeScript route tests](../../packages/provide-uterm-ts/src/server/recording-routes.test.ts)
and [Rust integration tests](../../packages/provide-uterm-rust/tests/server_admin_recording.rs)
exercise the server API. The library demos above exercise the store directly.

## Related docs

- [Recording data handling](./recording-data-handling.md) — operators, PII, retention
- [ARD: Session audit recording](../design/ard-session-audit-compliance-recording.md) — goals / as-built notes
- [Architecture](../ARCHITECTURE.md) — system overview
- [tradewars.space xterm → WSS](./tradewars-xterm-wss-architecture.md) — public browser edge vs local TWX doors
