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
symlink. The worker creates a mode 0600 socket and refuses to replace an
live socket or unrelated file. See [restart after a crash](#restart-after-a-crash)
for stale sockets. Treat access to that account as full access to the program.

## Add a hub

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

The initial grid is 80 columns by 24 rows. The worker handles snapshot
requests from its own emulator. It can repaint a newly attached terminal
even after a hub disconnect. Local keystrokes go straight to the PTY.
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

Read the initial ANSI repaint, then stream live output. Write raw input
bytes and close the local connection to detach. The CLI handles Ctrl+]
locally. SDK callers choose their own detach shortcut. See
[local prompts](local-overlay.md) for a one-key overlay and
[browser embedding](../packages/provide-uterm-frontend/EMBED.md) for a
viewer with a fixed grid, zoom and panning.

## Check interoperability

Run [the worker harness](../tests/interop/worker.py) with built binaries in
a Unix environment with the Python server dependencies installed. For example,

```sh
python tests/interop/worker.py --matrix --cli rust /path/to/uterm \
  --cli python uterm --cli go /path/to/uterm-go \
  --cli ts 'node packages/provide-uterm-ts/bin/uterm-ts.mjs' \
  --cli cs 'dotnet /path/to/uterm.dll'
```

Each pairing starts a new PTY and a loopback protocol fixture. It checks the
worker route, authorization header, input mode, private socket, duplicate
attachment refusal, detach key,
screen after erasure, Unicode output, hub disconnect, snapshot after
reconnection and cleanup. Each worker also checks token files with no line
ending, one LF or one CRLF, and rejects bare CR or multiple line endings.
The hub here is a fixture. Hosted server interoperability has its own
[live matrix](../conformance/live/README.md).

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
