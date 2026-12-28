# Session Recording

The casts exercise the recording stores directly. Each one writes a known
sequence of snapshots and checks the stored events. For live sessions, the
[recording settings](../../docs/operations/recording-data-handling.md) determine
what is saved and when.

**What you'll see:** Library demos (Python / Go / C#) start a `LocalFile*` recording store,
append a short deploy story as **screen snapshots**, then print JSONL metadata and a sample
line. The multi-language asciinema casts prove each implementation persists the same
lifecycle (`log_start` → `snapshot`… → `log_stop`).

## Multi-language terminal casts

| Language | Cast | Store type |
|----------|------|------------|
| **Python** | [python/terminal.cast](python/terminal.cast) | `LocalFileRecordingStore` |
| **Go** | [go/terminal.cast](go/terminal.cast) | `recording.LocalFileStore` |
| **C#** | [csharp/terminal.cast](csharp/terminal.cast) | `Provide.Uterm.Recording.LocalFileStore` |

Legacy root [terminal.cast](terminal.cast) is refreshed from the **Python** matrix cast.

**Contract + diagrams:** [docs/operations/recording-store-parity.md](../../docs/operations/recording-store-parity.md)
(lifecycle sequence, cross-language map, query rules).

### Re-record the matrix

From the repo root (requires `asciinema`, `go`, `dotnet`):

```bash
uv run python -m scripts.demos.record_recording_matrix
# or a subset:
uv run python -m scripts.demos.record_recording_matrix --langs python,go,csharp
```

Demo programs (also runnable without asciinema):

```bash
uv run python scripts/demos/recording_matrix/demo_python.py
(cd packages/provide-uterm-go && go run ./cmd/demo-recording)
dotnet run --project packages/provide-uterm-csharp/cmd/RecordingDemo -c Release
```

### Thin server HTTP surface (annotate + meta/entries/download)

Same four REST routes as Python `routes/sessions.py`, on Go and C# servers:

```bash
(cd packages/provide-uterm-go && go run ./cmd/demo-recording-http)
dotnet run --project packages/provide-uterm-csharp/cmd/RecordingHttpDemo -c Release
```

See [recording-store-parity.md](../../docs/operations/recording-store-parity.md)
for the route table and auth capabilities.

## Full-stack browser demo (Python server)

The original server+browser recorder still lives in
`scripts/demos/record_recording.py` (FastAPI + hijack + replay UI).

[Watch the edited walkthrough](https://uterm.io/demos/recording/) · [Video bundle](https://github.com/provide-io/site-uterm-io/releases/tag/demo-assets)

MP4 files are generated locally.

| File | Description |
|------|-------------|
| `browser_trim.mp4` | Highlight clip (Python server UI) |
| [terminal.cast](terminal.cast) | Library-level Python cast (matrix) |
| [screenshots/](screenshots/) | Browser stills from full-stack demo |

[All recordings](../README.md) · [Documentation](../../docs/README.md) · [Recorder](../../scripts/demos/record_recording.py)
