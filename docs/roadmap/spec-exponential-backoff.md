# Browser reconnect delays

**Proposal** · [Roadmap](README.md)

The [control socket](../../packages/provide-uterm-frontend/src/hijack-websocket.ts)
waits 1, 2, 5, 10 and then 30 seconds between attempts. It repeats the last
delay and lets the user retry immediately.

Evaluate adding jitter to spread reconnect attempts across time. Define when
a stable connection resets the schedule. Use a controlled clock to check the
countdown, cancellation and manual retry without depending on wall time.
