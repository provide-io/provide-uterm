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

The parent directory must be owned by the current user, with no group or
other permissions. Neither the directory itself nor the socket may be a
symlink. The worker creates a mode 0600 socket and refuses to replace an
existing path. Treat access to that account as full access to the program.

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
worker route, authorization header, input mode, private socket, detach key,
screen after erasure, Unicode output, hub disconnect, snapshot after
reconnection and cleanup. This checks worker-to-client combinations.
The hub here is a fixture. Hosted server interoperability has its own
[live matrix](../conformance/live/README.md).
