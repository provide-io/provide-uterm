# Keep a program running between attachments

The worker owns a Unix pseudo-terminal (PTY) and a UTF-8 terminal emulator.
It stays in the foreground when the last viewer disconnects. Run the worker
under a process supervisor if it needs to outlive the launching shell.
A restart starts a new program. There is no on-disk checkpoint.

## Try a local session

In one terminal, create a private directory and start the worker. Pick a
short absolute path. The socket path can use at most 100 UTF-8 bytes.

```sh
mkdir -m 700 "$HOME/.uterm-demo"
uterm worker --id example --socket "$HOME/.uterm-demo/session" -- /bin/sh
```

In another terminal on the same machine, using the same OS account, run

```sh
uterm attach --socket "$HOME/.uterm-demo/session"
```

Type `echo hello`, then press **Ctrl+]**. Run the attach command again.
You should see the current screen, including the greeting. Type `exit` to
end the shell. Its worker exits and removes the socket. EOF on the attaching
client detaches it. A second simultaneous local attachment is refused.

Wait for the initial repaint before sending input. An attachment that closes
before repainting exits with an error. Once connected, a viewer can disconnect
when the program exits or when the viewer falls behind. Each worker bounds the
output it queues for a local viewer so that a stalled terminal cannot stall
the program or other viewers. If the worker is still running, attach again to
see its current screen. Output that scrolled away during the gap is not replayed.

The parent directory must be owned by the current user, with no group or
other permissions. Neither the directory itself nor the socket may be a
symlink. The worker creates a mode 0600 socket and refuses to replace a
live socket or unrelated file. See [restart after a crash](#restart-after-a-crash)
for stale sockets. Treat access to that account as full access to the program.

Use `--cwd /absolute/path` to select the child directory and repeat
`--env NAME=value` to override individual inherited variables. Use shell-style
variable names and supply each name once. Command arguments may be visible
to other processes. Keep secrets out of command arguments.

The worker defaults to 80 columns by 24 rows. Set `--cols` and `--rows`
at launch to choose the initial size. An interactive attachment follows
the terminal size. Use `uterm attach --socket PATH --cols 100 --rows 30`
to send an explicit size instead. Width is 1–512 and height is 1–256.
The host, hub and local client share a single grid. The last resize wins.

## Add a hub

Declare the worker on the server to use session lookup and control leases.
Give it the same ID as the worker. This example belongs in the server's
TOML configuration alongside the usual authentication settings.

```toml
[[sessions]]
session_id = "example"
connector_type = "external"
```

External IDs start with an ASCII letter or digit and use up to 64 ASCII
letters, digits, underscores or hyphens. Omit connector settings. The hub
does not launch this program. It reports a connected worker as running and
a disconnected worker as stopped. Start, stop and restart on the hub leave
the program alone. Use the host to manage its lifetime. The session starts
with remote input restricted to a control lease.

Registration alone never creates a managed session. An undeclared ID can
still carry a transient stream for sharing. Session lookup and takeover
require an explicit definition. Set the owner, tenant, visibility and
recording settings on that definition. The server applies its normal
browser roles. With recording enabled, external output produces `term`
entries and screen snapshots produce `read` entries. Treat recordings as
sensitive even when recording redaction is enabled.

Start the worker on the machine that owns the program.

```sh
uterm worker --id example --socket "$HOME/.uterm-demo/session" \
  --server https://hub.example --token-file "$HOME/.uterm-worker-token" \
  -- /bin/sh
```

Use a worker ID of 1–64 ASCII letters, digits, dots, underscores or hyphens,
starting with a letter or digit. The worker connects to
`/ws/worker/example/term` and requests hijack mode, where remote input requires
a control lease. Keep the token in a protected regular file with 1–8192
printable ASCII characters, no spaces and at most one final LF or CRLF.
Use TLS outside loopback. Leave out both options to stay local.

The worker handles snapshot
requests from its own emulator. It can repaint a newly attached terminal
even after a hub disconnect. The plain screen, cursor, dimensions and hash
are available on the snapshot. The optional `ansi_repaint` restores colors,
the active screen and mouse modes. It comes from the same filtered emulator
as the remote screen. Hubs with an output policy omit this field so an
alternate rendering cannot bypass that policy. Local keystrokes go straight to the PTY.
The program's output, including any echoed input, can reach remote viewers.
[Server output policies](output-policy.md) apply at the hub. Local access
does not pass through the hub's permissions or filters.

## Embed a worker

Pass an argument vector directly. Use the SDK in your host process.
There is no dependency on another port's executable.

| SDK | Run | Attach |
|---|---|---|
| Rust | `provide_uterm::persistent_worker::WorkerOptions::run` with a cancellation token | `persistent_worker::attach` |
| Python | `provide.uterm.persistent_worker.PersistentWorker.run()` as an asyncio task | `await attach(path)` in the same module |
| Go | `worker.Run(ctx, cfg)` | `worker.Attach(ctx, path)` |
| TypeScript (Node) | `startWorker(options)` from `provide-uterm-ts/worker`, then await `done` | `attachWorker(path)` |
| C# | `Provide.Uterm.Worker.PersistentWorker.RunAsync` | `PersistentWorker.AttachAsync` |

For in-process control, retain the worker object in Python and C#, the
result of `await startWorker(options)` in Node, the result of
`worker.Start(ctx, cfg)` in Go, or `options.start().await?` in Rust.

| SDK | Local screen | Input | Interactive viewer | Grid | Stop | Remote output hook |
|---|---|---|---|---|---|---|
| Rust | `snapshot()` | `send_bytes(data).await` | `attached()` | `resize(cols, rows).await` | `shutdown()`, then `wait().await` | `remote_filter` |
| Go | `Snapshot()` | `Send(ctx, data)` | `Attached()` | `Resize(cols, rows)` | `Shutdown(ctx)` | `RemoteOutput` |
| Python | `snapshot()` | `await send(data)` | `attached` | `await resize(cols, rows)` | `await shutdown()` | `remote_filter` |
| TypeScript | `snapshot()` | `send(data)` | `attached` | `resize(cols, rows)` | `await shutdown()` | `remoteOutput` |
| C# | `Snapshot()` | `await SendAsync(data)` | `Attached` | `Resize(cols, rows)` | `await ShutdownAsync()` | `remoteFilter` |

The host can read the local screen and send input without taking the
interactive attachment. One person can attach while the host stays active.
Coordinate simultaneous input in your application.

An optional SDK output filter transforms decoded chunks before they leave
the worker. The worker builds hub snapshots from the transformed stream.
The local terminal and host still see the original output. A stateless
replacement can miss text split across reads. Use a stateful filter that
holds partial matches when that matters.

### Ask the attached person for a key

Subscribe before starting the viewer. Query the current attachment state
if a subscriber falls behind. A host can keep reading snapshots and sending
input during a prompt. Only the local viewer displays the prompt. The CLI
uses [LocalOverlay](local-overlay.md) and consumes the keyboard read that
answers it. A fresh repaint follows even if the program changed meanwhile.
Handle cancellation and disconnection without treating either as approval.

| SDK | Attachment changes | Request | Normal process exit |
|---|---|---|---|
| Rust | `attachment_changes().recv().await` | `prompt(label, duration).await` | `wait().await?` returns an optional code |
| Python | `on_attachment=callback` | `await worker.prompt(label, timeout=10)` | `exit_code` after the task completes |
| Go | `AttachmentChanges()` | `Prompt(ctx, label)` with a deadline | `ExitCode()` after `Wait()` |
| Node | `onAttachmentChange(listener)` | `await worker.prompt(label, 10000)` in milliseconds | `exitCode` after `done` |
| C# | `AttachmentChanged` | `await worker.PromptAsync(label, TimeSpan.FromSeconds(10))` | `ExitCode` after `RunAsync` |

### Local socket protocol

Use Rust `Attachment`, Python or C# `LocalAttachment`, Node `LocalOutput`,
or Go's `worker.Attach` connection to process fragmented control messages.
Keep one decoder per connection. The first display bytes repaint the
screen. Close to detach. The CLI reserves Ctrl+] locally.

Double each literal byte `0x1d` in ordinary terminal data in both directions.
Control messages begin with one `0x1d` and an ASCII letter. Integers are
unsigned, big-endian. Lengths count bytes. Control payloads use their
declared lengths without doubling.

| Direction | Letter | Payload |
|---|---|---|
| Viewer to worker | R | Columns and rows, 16 bits each |
| Worker to viewer | P | 32-bit request ID, 16-bit columns, 16-bit length, UTF-8 label |
| Viewer to worker | K | Same ID, 8-bit length, one printable UTF-8 scalar of 1–4 bytes or zero length to cancel |
| Worker to viewer | E | Same ID, followed by ordinary repaint data |

One request can be active at a time. Keep reading the socket after replying
and consume local keyboard input until E. Discard partial frames on close.
A slow viewer can be disconnected and can reattach for a new repaint.

## Check interoperability

Run [the worker harness](../tests/interop/worker.py) with built binaries in
a Unix environment with the Python server dependencies installed. For example,

```sh
python tests/interop/worker.py --matrix --cli rust /path/to/uterm \
  --cli python uterm --cli go /path/to/uterm-go \
  --cli ts 'node packages/provide-uterm-ts/bin/uterm-ts.mjs' \
  --cli cs 'dotnet /path/to/uterm.dll'
```

To exercise the host APIs, append the following flags to the command.
Build the Rust example with Cargo, the Go driver with `go build` in its
module, and the C# WorkerHost test project in Release mode first.

```sh
  --host rust /path/to/examples/worker_host \
  --host python 'python tests/interop/python_host.py' \
  --host go /path/to/hostdriver \
  --host ts 'node packages/provide-uterm-ts/scripts/worker-host.ts' \
  --host cs 'dotnet /path/to/WorkerHost.dll'
```

With all five drivers, the harness tests 25 offline host/viewer pairings,
then 25 worker/server combinations with an authenticated late browser,
recording, takeover and a second local viewer. Append `--host-only` to
run just the offline cases.

Each fixture pairing starts a new PTY and a loopback protocol fixture. It checks the
worker route, authorization header, input mode, private socket, duplicate
attachment refusal, detach key,
screen after erasure, Unicode output, hub disconnect, snapshot after
reconnection and cleanup. Each worker also checks token files with no line
ending, one LF or one CRLF, and rejects bare CR or multiple line endings.
The hub here is a fixture. Hosted server interoperability has its own
[live matrix](../conformance/live/README.md).

Run [the real server test](../tests/interop/external.py) with the same
`--cli` arguments, omitting `--matrix`. It starts each server on loopback
with temporary credentials and checks every worker against it. Use
`--server rust` to select just the Rust hub.

Run [the local terminal test](../tests/interop/attach_tty.py) with those
same `--cli` arguments. It uses a second pseudo-terminal as the viewer.
It changes that terminal's window size, checks the dimensions inside the
program, sends a keystroke and detaches with Ctrl+].

## Restart after a crash

Use a private runtime directory on a local Unix filesystem that supports
hard links to sockets. The worker creates a mode 0600 socket and a hard link
named `<socket>.uterm-v1-<pid>-<nonce>`. Node also reserves `<socket>.u` for
its listener. Keep these names together. Keep the directory private until
the worker has exited.

After a crash, rerun the worker command with the same socket path. Any of
the five ports can recover it. Recovery requires a matching ownership link,
the original process ID to be absent, and a refused connection. One contender
claims that generation by renaming the link, then rechecks the socket's
identity before removing it. A successful restart starts a fresh program.

If the old process ID was reused, the filesystem lacks socket hard links,
or a crash interrupted startup before the worker recorded ownership, startup
can fail. Use a fresh private directory and confirm through your supervisor
that the old program has stopped. Leave unrelated files and sockets alone.
A supervisor can remove a runtime directory dedicated to that worker after
all its processes exit.

[The lifecycle test](../tests/interop/worker_lifecycle.py) takes the same
`--cli` arguments as the worker harness. Pass foreground executables directly.
It stops only its own test workers, checks recovery after an abrupt exit,
and verifies that normal termination leaves a replacement file intact.

## Terminal queries and redraws

The worker owns terminal replies even while detached. Only its local
emulator answers the child. The filtered screen has its own parser and
never writes to the PTY. The worker consumes requests before sending
display bytes to either a local attachment or a hub. A viewer joining
late receives a paint of the current state without a replay of queries.

| Request | Worker response |
| --- | --- |
| Primary device attributes, CSI c or CSI 0 c | CSI ? 1 ; 0 c (VT100 without optional extensions) |
| Operating status, CSI 5 n | CSI 0 n |
| Cursor position, CSI 6 n | CSI row ; column R, one-based |
| Private cursor position, CSI ? 6 n | CSI ? row ; column R |
| OSC 10 or 11 followed by ; ? and BEL or ST | Configured foreground or background as OSC 10 or 11 followed by ; rgb:rrrr/gggg/bbbb ST. Silent when unset. |
| Keyboard flags, CSI ? u | CSI ? flags u |
| Private mode, CSI ? n $ p | CSI ? n ; status $ y. Status 1 means set, 2 reset and 0 unrecognised. |
| Terminal version, CSI > 0 q, secondary attributes and other unknown requests | No reply |

Spaces in the table separate fields for readability. Applications that
require a colour response may time out or choose their own default.
Set each colour independently at startup, for example
`uterm worker --id demo --socket "$socket" --foreground '#eeeeee' --background '#192233' -- /bin/sh`.
The worker expands each byte to a 16-bit channel by repeating the byte.
These settings describe the host palette to applications. They do not
recolour a viewer. The worker tracks private modes 1, 5, 6, 7, 25, 47,
1000, 1002–1006, 1015, 1047, 1049 and 2004. Mode 2026 is unrecognised.

The worker discards APC, DCS, PM and SOS bodies as they arrive. Graphics
encoded in those strings do not appear in the text snapshot. CAN and SUB
cancel a partial sequence. ESC starts another escape sequence.

Repaints retain indexed colours so each viewer can apply its own palette.
Repaints also preserve faint and concealed text. SGR 22 clears bold and
faint together. SGR 28 clears concealment. The plain `screen` field keeps
the original characters, including concealed text. Anyone with access to
that field can read it. Use output filtering for sensitive data.

Underline styles 1 through 5 repaint as a single underline. Style 0
removes it. Workers consume underline colours and resets without storing
the colour. They retain the text of OSC 8 links and omit link targets.
Foreground and background accept indexed and RGB forms with either
semicolon or colon parameters.

Focus reporting, keyboard flags and modifyOtherKeys survive a late join.
Keyboard flags in a repaint are absolute. An interactive attachment saves
the keyboard stack once and pops once on exit. DEC mode restoration depends
on support for saving and restoring private modes. On terminals without a
readable prior modifyOtherKeys setting the client returns it to level zero.

Use the same CLI definitions as the worker harness with
<code>--queries rust</code> to run the four viewer combinations against
a Rust hub twice, with colours set and unset. Use <code>--replay</code> for Vim, Neovim and Claude Code.
The replay check uses the frontend's xterm.js dependency. Each editor recording
starts with an empty configuration and an unnamed buffer containing
“Shared terminal”. The captures end before editor teardown and contain
only PTY output. The Claude Code 2.1.358 recording stops at the first theme
picker. It used an empty home and config directory with no project, login
or prompt. The reviewed output includes dim line numbers on the normal
screen. The oracle compares the early stream, late local repaint and hub
`ansi_repaint` with the original bytes rendered in xterm.js.
The fixture includes SHA-256 digests of the original bytes.
