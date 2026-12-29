# Diagnosing Go server stalls

Use the [Go server](../../packages/provide-uterm-go/README.md#build--run) with
Go 1.27.5 or the newer toolchain specified in its
[module](../../packages/provide-uterm-go/go.mod). These options apply to
the standalone Go server and applications calling its `Run` or `Serve`
methods. An embedded `Handler()` alone does not start a recorder.

## Capture the lead-up to a stall

Recording is off by default. From the Go package directory, after building the
binary, start a local instance with a private directory.

```bash
trace_dir=$(mktemp -d)
printf 'Trace directory: %s\n' "$trace_dir"
UTERM_GO_FLIGHT_DIR="$trace_dir" UTERM_GO_FLIGHT_SLOW=5s \
  ./bin/uterm server --host 127.0.0.1 --port 27780
```

Use the same server configuration you would normally use. Reproduce the
delay. Look for `uterm_flight_saved` and open the file it names with
`go tool trace /path/to/uterm-….trace`. The scheduler timeline can show
whether goroutines were running, blocked or waiting for CPU.

| Setting | Effect |
| --- | --- |
| `UTERM_GO_FLIGHT_DIR` | Existing private directory. Omit or leave empty to disable recording. |
| `UTERM_GO_FLIGHT_SLOW` | Positive Go duration, default `5s`. Triggers while a monitored handler is still running. |
| `UTERM_GO_FLIGHT_GOROUTINES` | Optional positive count. Samples the entire process once a second and triggers at or above the count. Choose a value above your normal peak. |

The first trigger attempts one snapshot and stops recording. Restart with
the settings to rearm. No trigger means no file. Startup rejects invalid
settings or a second recorder in the process. File creation and write failures
are logged. The recorder targets a rolling 15 seconds and 16 MiB. The byte
target takes priority. Neither value is a hard limit on memory or output size.

Slow-operation monitoring covers session creation, deletion, connection,
disconnection and restart, lease acquisition, heartbeat, send and release,
fan-out sends, and recording metadata and entries. The timer starts at the
handler, after access middleware. WebSockets, downloads, long polls and
event streams can stay open normally and do not start this timer.

The trace covers the **whole Go process**. Treat traces and profiles as
sensitive, keep them outside the web root and remove them when finished.
This feature exposes no HTTP debugging endpoint. A runtime trace is separate
from [terminal recordings](recording-data-handling.md).

## Find blocked work

Look for the `uterm.operation` label in goroutine profiles and labeled
tracebacks. Static values identify workers such as `terminal.reader`,
`recording.flush`, `fanout.send`, `ws.browser`, `ws.worker`, `ws.vnc` and
`ws.tunnel`. The labels added here exclude session IDs, URLs and input.
Trace regions use the same names for instrumented handlers.

From the Go package directory run the focused checks with

```bash
go test -race -count=1 -run '^Test(LifecycleLeaks|Flight)' . ./server
```

The lifecycle tests inspect Go's `goroutineleak` profile after cleanup for
each labeled scenario. This detects certain permanently blocked goroutines.
A goroutine still reachable through live state can escape detection. Use
explicit shutdown assertions and the [race and coverage gates](../../packages/provide-uterm-go/README.md#quality-gate)
as well. High goroutine count alone does not establish a leak.
