# Login capture and recovery

[Documentation](../README.md) / [Server comparison](../protocol-matrix.md)

Use this reference when implementing a capture producer or restoring captured sessions after a restart.

[Capture wire](#capture-wire) · [Login record (adoption)](#login-record-adoption)

## Capture wire

What a `pty_capture` session reads from its Unix socket: traffic captured from
a program by `libuterm_capture` (the LD_PRELOAD/DYLD shim), plus what the pty's
owner adds. Owner-only socket (`0600`) unless
`[pam] capture_socket_mode` says otherwise (below).

### Capture socket mode

`[pam] capture_socket_mode` is the permission every capture socket the server
binds for a `pty_capture` session gets: the ones PAM asks for in
`capture_socket_dir`, the ones a sessions API create names in its
`connector_config.socket_path` (a play mirror beside them, say), and the ones
re-bound for a session kept across a restart. Connecting to a Unix socket needs
write permission on it, so the mode says who may produce into the socket, and
so read and type into the terminal.

- A TOML integer, `0o600` (the default: only the server's user) or `0o660`
  (the socket directory's group too). It is for a server that runs as a user
  of its own while the producers (the shim, a session supervisor) run as
  another. The group comes from the directory, made setgid, so the server
  needs no chown and no group name.
- Anything else is refused at load, naming the key: another mode
  `pam.capture_socket_mode must be 0o600 or 0o660, got: 0o644` (written as
  Python's `oct()` writes it, `-0o1` for a negative one), and a value that is
  not an integer (a string such as `"0o660"` or `"432"`, a float, a bool)
  `pam.capture_socket_mode must be an integer: 0o600 or 0o660`. Python prefixes
  its config errors `Value error, `, as for every field. JavaScript has one
  number type, so TypeScript reads `432.0` as 432 and accepts it.
- The mode is set between the bind and the listen: until it listens, a socket
  refuses every connection. No umask is changed, which is the whole process's.
- The mode is the server's, never the session's: the runtime adds it to the
  config a capture connector is given (`socket_mode`), over anything the
  stored `connector_config` says, and it is never stored, so a kept session's
  file does not carry it. A capture connector built directly accepts
  `socket_mode` (`0o600` or `0o660`, refused otherwise as
  `capture socket mode must be ...`); a different mode for a running one is
  left for a restart, as a different socket is.
- Not the PAM notify socket: `pam_uterm` writes that one as root, and it stays
  owner-only.
- `/api/health` lists `capture.socket_mode` in `features` when the mode is
  `0o660` (Python, Go, Rust and TypeScript), so a producer running as another user can tell
  that it will be able to connect.

`[1 byte channel][4 bytes length, big-endian][N bytes payload]`, `N` at most
16 MiB; a larger claim drops the connection before the body is read.

| Channel | Name | Payload | Sent by | Python server | Go server | Rust server |
|---------|------|---------|---------|---------------|-----------|---|
| `0x01` | stdout | Raw bytes the program wrote | shim | Screen (emulated), streamed as `term` | Screen (emulated by the hosted `TransportSession`), streamed as `term` | Screen (emulated by the hosted `TransportSession`), streamed as `term` |
| `0x02` | stdin | Raw bytes the program read | shim | Counted for analysis | Counted for analysis | Counted for analysis |
| `0x03` | connect | Peer address, UTF-8 | shim | Logged for analysis (last 100) | Logged for analysis (last 100) | Logged for analysis (last 100) |
| `0x04` | stats | Shim writer counters, ASCII `key=value` | shim | Reported in analysis | Ignored | Reported in analysis |
| `0x05` | geometry | `>HH` cols, rows; each 1-1000 | pty owner (supervisor); the LD_PRELOAD shim too, from `TIOCGWINSZ` on connect and at most once per 250 ms on the write path, when the size changed | `CaptureConnector` resizes as `reconfigure` does (re-emulates output since the last clear), and `poll_messages` returns a `snapshot`, which the runtime sends to the hub | `pty.CaptureConnector` takes the size and returns a `snapshot`; `CaptureTransport` turns it into `TransportSession.Resize` (the session's emulator rebuilt at the new size from output since the last clear), and the worker bridge sends the hub a `snapshot` unasked | As Go: `pty::CaptureConnector` takes the size and returns a `snapshot`; `connectors::CaptureTransport` resizes the session's emulator |
| `0x06` | input | UTF-8 absolute path; the producer's keystroke-socket path. Empty payload withdraws | A producer that can deliver keystrokes (a supervisor); never the shim, which has no keystroke socket to name | `CaptureConnector.poll_messages` validates the path convention (`.sock` → `.stdin.sock`), the peer (`SO_PEERCRED` pid must be the login's pid or a descendant, walking `/proc` parent links), then sets `stdin_socket_path` in place, closing any open writer. An admin-set path in the config wins over an announcement | `pty.CaptureConnector.PollMessages` mirrors the Python logic: convention check, peer-pid check, `stdinSocketPath` set in place. `configStdinSocketPath` field tracks the config-set path so an admin PATCH wins | As Python: `CaptureConnector::poll_messages` checks the path convention and the peer; a config-set path wins |

- A reader ignores a channel it does not know, so a producer can send a newer
  channel to an older connector unconditionally.
- A geometry payload that is not exactly four bytes, or names a side outside
  1-1000, is ignored and the stream continues (its length kept the framing
  intact). A geometry naming the current size emits nothing; of several
  read in one poll, the last valid one is applied, once, and painted once.
- Either way the hub broadcasts the worker's `snapshot` to every viewer and
  watcher; that is how they learn the size. A restarted Go session comes back
  at the last geometry, not the configured size.
- An admin `PATCH` that carries the size the config already named (a stored
  definition replaced for another reason) leaves a geometry-set size alone in
  Python and Go; one naming a new size applies. The stored definition keeps the
  configured size either way.
- Geometry is state, but it shares the capture queue (4096 frames, oldest
  dropped first): under backpressure a geometry frame can be lost, so a
  producer resends it on its next resize, or periodically.
- After a geometry frame the connector's snapshots report the new `cols` and
  `rows`. `uterm-session` dispatches `uterm:geometry` (`detail: {cols, rows}`)
  when a snapshot's size (positive whole numbers only) differs from the last it
  saw since its terminal was made, after that terminal exists and before it
  paints the snapshot, so a page that sizes its own terminal can follow.
- Declared in `provide.uterm.pty.capture` (Python), `pty/capture.go` (Go),
  `src/pty/captureframe.rs` (Rust),
  `src/pty/capture.ts` (TypeScript), `Pty/CaptureConnector.cs` (C#) and
  `native/capture/capture.c` (the shim). `scripts/check_protocol_drift.py`
  requires all six to declare the same channels with the same bytes.
- `capture_geometry_frame` in `spec/behavior_vectors.json` (generated from the
  Python reference) holds all five connectors
  to one reading of each frame.
- `capture_input_frame` in `spec/behavior_vectors.json` holds `parse_input_path`
  (the parser) to the same shapes across ports: accepted absolute path, root-only,
  empty (withdraw), relative (rejected), non-UTF-8 (rejected), over-max-len
  (rejected). The connector's convention check and peer-pid check are tested
  separately; the vectors test the parser only.
- The input channel's path convention keeps the path out of a producer's
  choosing: the connector accepts only the capture socket's path with `.sock`
  replaced by `.stdin.sock` (Black Betty's `remote_input_socket_from_capture_socket`).
  A future relaxed rule (any socket in the capture directory) needs no wire change.
- The peer check (`SO_PEERCRED` pid must be the login's pid or a descendant,
  walking `/proc/<pid>/stat` parent links, at most 64 steps) is Linux-only.
  On macOS (no `SO_PEERCRED`), `0x06` is refused with
  `capture_input_refused reason=peer_unverifiable`; an admin-set
  `stdin_socket_path` still works there.
- An empty `0x06` payload withdraws the path: the connector clears
  `stdin_socket_path` and closes any open writer, as `reconfigure` does when
  `stdin_socket_path` is cleared. A producer announces the path on every
  connect, so the first `0x06` wins and subsequent ones are idempotent.
- The TypeScript connector treats the frames as Rust's does, but refuses `0x06`
  on every system with `peer_unverifiable`: Node has no `SO_PEERCRED`.

### Capture sessions across a restart

`[session_persistence]`. A PAM capture session, one
whose id is `pam-<user>-capture-<pid>-<start ticks>` (`<user>` ASCII
`[A-Za-z0-9_-]`, the id at most 200 bytes, pid and ticks int64), is kept in one
JSON file under `state_dir`: `live/<id>.json` while it exists,
`previous/<id>.json` once it has ended.

`state_dir` is named outright, never derived, so two servers do not share one
by accident: required when `persist_capture` is on or `previous_keep_days` is
above 0 (`session_persistence.state_dir is required when
session_persistence.persist_capture is on or session_persistence.previous_keep_days
is above 0`), and absolute (`session_persistence.state_dir must be an absolute
path, got: <path>`, the path as `pathlib` writes it). At startup it is created
`0700` if missing (its parent must exist), and a server whose `state_dir` is
not a `0700` directory this user owns does not start:
`session_persistence.state_dir <path>: mode 0755, not 0700`, `...: not a
directory this user owns`, or `...: cannot create: ENOENT`. A `live/` or
`previous/` directory that will not do the same way is skipped with
`capture_state_dir_ignored` (`error=` the reason, or `cannot list: EACCES`),
never fatal. Both ports write and read the same
format (`packages/provide-uterm-go/capturestate/testdata/capture_record_golden.json`
holds the reference's files and its refusals):

```json
{"format": 1, "kind": "live",
 "session": {"session_id": "...", "connector_type": "pty_capture", "...": "the whole definition"},
 "recording_instance": "<hex>", "login": {"pid": 4242, "start_ticks": 777},
 "screen": {"ansi": "<ansi_screen()>", "cols": 80, "rows": 24},
 "scrollback": ["<plain text>"], "saved_at": 1760875200.5}
```

A previous record has `"kind": "previous"` and `"ended_at"`; `screen` is
`null` until one was taken. Both ports judge a file on its JSON, so they accept
and refuse the same files.

- `format` is the compatibility contract: a newer one than the build reads is
  refused (`newer format: 2`), one below 1 or not an integer is `unknown
  format`. A change an older build could not read safely, beyond a definition
  key added or removed, is a new format.
- Within a format, builds may differ in the definition's keys, since an
  upgrade or a downgrade restarts on the files the other build wrote. A key
  this build does not know is ignored, never folded into `connector_config`
  and never matched by case; it is noted once a file at load, as
  `capture_state_keys_ignored path=... keys=a,b` at info, not a warning. A
  missing key that has a default takes the model's (`display_name` the id,
  `input_mode` `open`, `auto_start` true, `tags` `[]`, `recording_enabled`
  null, `created_at` now, `ephemeral` and `presence` false,
  `auto_transfer_idle_s` 30, `keystroke_queue` `display`, `keystroke_replay_confirm` true). `session_id`,
  `connector_type`, `connector_config`, `owner`, `tenant_id` and `visibility`
  are never defaulted, since a default would change what the session connects to
  or who reads it: without one, `bad session: <key>`. A `tenant_id` is null or
  the id of a tenant as it is written.
- Every key present is of its JSON type (`bad session: <key>`); `login` and
  `screen` have exactly their keys, with int64 numbers; `scrollback` is a list
  of strings; `saved_at` and `ended_at` are finite and not negative.

Bytes that are not one JSON object (not UTF-8, `NaN`, nested past the parser)
are `not an object`. Any other refusal is a reason with no file content in it
(`session id is not the file's name`, `owned by another user`, `not a regular
file`, `too large` past 16 MiB, `cannot open: ELOOP` for a symlink, `cannot
read: EIO` on a failing disk, by errno name in both ports), logged as
`capture_state_file_ignored` and skipped; a previous session's read answers
it 404, as a file gone since it was listed. The file is opened without
following a symlink and without blocking, so a FIFO is refused rather than
waited on.

- With `persist_capture`, the definition is written on create, update and mode
  change (in Go outside the registry's and the store's locks, in order per
  session); the screen on the recording's settle trigger, as a second sink that
  runs with no recording and past its quota, at most once a second and only
  when it changed; and once more as the session stops.
- At startup, after the control plane's migration and before sessions
  auto-start, each live file is re-created under its id, definition and
  recording instance (its recording is kept), and its first connector is
  painted with the saved screen, CRLF for LF, which also stands in for the
  output since the last clear on a resize. The screen stays pending until a
  start succeeds, so a first start that fails leaves it for the retry. The
  scrollback kept so far carries over every start, a stop and start in this
  process as much as a restart. Its socket must pass the
  confinement PAM's open applies, and its login's pid must still report the
  start ticks the id names; otherwise it ends.
- With `previous_keep_days` above 0, a session that ends (PAM close, `DELETE`,
  or found gone at startup, dated by its last save) is kept with its last
  screen and up to `previous_scrollback_lines` rows of scrollback, the rows
  that scrolled off the top of the main screen (none from the alternate
  screen, or from a region that starts lower down). One that ended longer ago
  than its days (a login gone during a long downtime) is not written. Pruned
  past its days at startup and hourly, and past 20 per owner of a tenant, the newest kept;
  a definition with no owner counts against the PAM user its id names. With 0
  the file is deleted.
- An admin can change a previous session's `owner` and `visibility` with
  `PATCH /api/previous-sessions/{id}` (Python, Go, Rust and TypeScript). The record is rewritten
  in place, atomically, with its screen, scrollback and `ended_at` kept, and
  counts against its new owner's 20 from then on: if that owner already has 20
  newer ones, this record is the one pruned.
- A capture socket takes over only a stale socket at its path: both ports
  probe it first (`lstat`, then a connect, in Python on a thread so the loop
  is not held) and remove it only when the connect is refused. One something still listens on, another session's, is left and
  the bind fails (`capture socket is in use: <path>` in Python, `EADDRINUSE`),
  as is one that does not say (another error, or no answer in time); a file
  that is not a socket is left for the bind to refuse.

## Login record (adoption)

When uterm restarts, a live SSH login is still alive but uterm's in-memory
session registry is gone. `restore_capture_sessions` re-creates sessions uterm
persisted itself; the adoption scan covers logins uterm never heard of — the
ones that opened while uterm was down.

### The login record file

In `mode=capture`, before notifying, `pam_uterm` writes the open event's JSON
line (the same bytes, `start_ticks` and `ssh_auth_info` included) to:

```
<cap_dir>/uterm-cap-<pid>.login
```

Created as root with `O_CREAT|O_EXCL|O_NOFOLLOW|O_CLOEXEC`, mode `0640`, its
group inherited from the setgid capture directory. A file already at that path
(a pid reused after a crash) is unlinked first. `pam_sm_close_session` unlinks
it. Records live in `/run` and vanish at reboot.

The `<pid>` is the PAM process's pid (the process that ran PAM). The JSON line
is the same one sent to the notify socket — same fields, same escaping, same
newline terminator.

### The startup scan

At startup, after `restore_capture_sessions` and before sessions auto-start,
uterm lists `uterm-cap-*.login` in the capture directory
(`pam.capture_socket_dir`, else the notify socket's directory) when
`pam.mode = "capture"`. The directory must be owned by root or by uterm's own
user and not be world-writable (its group may write), or nothing in it is
read. Each record is trusted no further than a PAM event, and less than a file
uterm wrote itself:

1. Opened with `O_NOFOLLOW|O_NONBLOCK` in the directory that was checked, and
   judged on the open descriptor: a regular file, owned by uid 0, not group- or
   world-writable, at most 16 KiB. A capture-group member can create files in
   the directory but cannot create one owned by root.
2. Parsed as a `PamEvent` with `event: open`, `mode: capture`; its `pid` must be
   the one in its name, and its `capture_socket` exactly
   `<dir>/uterm-cap-<pid>.sock`, confined to the capture directory.
3. Its `start_ticks` must be present and equal what `/proc/<pid>/stat` reports
   now. No start ticks, no adoption: a random-tag id cannot be proven.
4. Its id (`pam-<user>-capture-<pid>-<start_ticks>`) must not already be in the
   registry. A session `persist_capture` restored is left as restored, with its
   screen, owner and recording.

A record that passes is handled as PAM's open would have been: the same
`_on_open` path, so the session is created with decision 1's owner (the hook is
called with `adopted: true`). A record that fails is logged once at debug (a
dead login's leftover is normal after an sshd crash) or at warning (wrong
owner, wrong shape, socket not confined) and left alone: uterm cannot remove a
root-owned file from a sticky directory, and should not.

The scan runs once, at startup. Adoption does not require `persist_capture`:
without it, adoption alone re-creates every live login's session after a
restart, without its screen. The `sessions.capture.adopt` feature in
`/api/health` advertises it is in effect.

### Who reconnects

An adopted session binds the capture socket; a producer has to connect to it.
A supervisor retries until it can. The shim connects once, at process start, so
a shim-captured login that opened while uterm was down stays uncaptured:
adoption makes its session, and the session shows nothing until the login ends.
That is unchanged from today — the shim has no reconnect logic (C9).
