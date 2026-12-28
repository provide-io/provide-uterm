# Cloudflare terminal backpressure

**Implemented.** A slow viewer can miss intermediate terminal output while
other viewers keep up. Once that viewer catches up, the relay asks the producer
for a fresh screen. This preserves responsiveness without keeping an unlimited
queue of updates for each connection.

## Why count bytes?

A completed WebSocket send does not tell the Durable Object how much the
browser has received. The relay keeps its immediate queue guard and tracks
sent bytes separately for each viewer. The [browser](../../packages/provide-uterm-frontend/src/hijack-websocket.ts)
periodically sends a cumulative byte count on that connection, for example
`{"type":"ack","bytes":32768}`. Receipt does not guarantee xterm has painted
the screen.

## What happens under load?

1. The [flow controller](../../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/do/session_runtime/flow_control.py)
   subtracts acknowledged bytes from sent bytes. Above the high watermark the
   [relay](../../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/do/session_runtime/io.py)
   skips new `term` frames for that viewer.
2. When every recently acknowledging viewer is congested, the relay signals
   `flow_pause`. It signals `flow_resume` when that condition clears. These
   controls are separate from a user's hijack pause.
3. The decision excludes viewers without a recent acknowledgement. With no
   recent acknowledgements the controller does not request a pause. The relay
   reevaluates on broadcasts and acknowledgements. While paused, it also
   checks for silent viewers at each grace interval.
4. When a viewer drains below the low watermark, the relay sends that viewer
   the last available screen and asks the producer for a fresh one. The
   [recovery path](../../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/do/session_runtime/io.py)
   targets the viewers that missed output. A snapshot restores the screen,
   without replaying the missing bytes.

Viewers that never acknowledge bytes continue receiving output. For viewers
that have acknowledged at least once, a separate buffer limit still applies
after the grace interval expires. The relay can skip output and snapshots
until they catch up, or disconnect viewers that stay too far behind.

## Configuration

| [Worker setting](../../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py) | Default |
| --- | --- |
| `BACKPRESSURE_HIGH_WATER_BYTES` | 4,194,304 |
| `BACKPRESSURE_LOW_WATER_BYTES` | 1,048,576 |
| `BACKPRESSURE_ACK_GRACE_S` | 10 seconds |

[Controller tests](../../packages/provide-uterm-cloudflare/tests/test_flow_control.py) ·
[Relay tests](../../packages/provide-uterm-cloudflare/tests/test_backpressure_wiring.py)
