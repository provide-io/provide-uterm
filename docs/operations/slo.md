# Service SLOs

Use these targets during [release review](../release-governance.md). The thresholds are operational policy. Configure monitoring separately.

## User-facing latency SLOs

- Snapshot delivery latency (worker event -> browser receive):
  - p95: <= 350 ms
  - p99: <= 900 ms
- Command round-trip latency (browser input -> worker ack/event):
  - p95: <= 250 ms
  - p99: <= 700 ms
- Reconnect recovery time (browser WS reconnect -> first `hello`):
  - p95: <= 2.5 s
  - p99: <= 6.0 s

## Availability SLOs

- Browser WS successful connect rate: >= 99.9%
- Auth success rate for valid credentials: >= 99.99%

## Measurement

- Run load/churn with `scripts/load_profile.py`.
- Run restart-failure injection with `scripts/failure_injection.py` (scenarios: `restart`, `ws_flap`, `lease_expiry`).
- Run REST hijack latency probe with `scripts/latency_probe.py`.
- Run true hub->browser WS broadcast delivery probe with `scripts/ws_delivery_probe.py`.
  This measures the real worker-event->hub->WS delivery path via hijack-state broadcast frames.
- Note: `scripts/latency_probe.py` measures REST-hijack command/send and snapshot-fetch timings;
  use it as a comparative release-over-release signal, not a direct substitute for browser WS snapshot-delivery SLOs.
- Record results per release candidate in `artifacts/rc-baseline/`.
- Do not promote RCs that miss p95 or p99 targets without a written exception.

## RC-captured baseline (v0.4.0-rc3)

Live numbers measured against the reference server on the rc3 cut.
These are historical reference values. Capture a new baseline for each release and deployment.

| Probe | p95 | p99 | Source |
|---|---|---|---|
| Browser WS connect | ~22 ms | **23.86 ms** | `artifacts/load-profile/load-profile-*.txt` |
| Browser WS hello frame after connect | ~3.4 ms | **5.68 ms** | (same) |
| Session reconnect after disrupt | — | **3.13 ms** | `artifacts/rollback-drill/rollback-drill-*.json` |

All three are well under the SLO targets above. The hello-frame
number (5.68 ms p99) is the tightest one and the most sensitive to
control channel changes — if you touch `provide.uterm.control_channel`
or the hub's hello-emission path, re-run `scripts/load_profile.py`
before landing.

## Alerting thresholds

Page on-call when *any* of these fire in production for >5 min:

- Browser WS connect p95 > 500 ms (≈ 20× historical baseline; symptom
  of uvicorn/asgi backpressure or DNS issues upstream).
- Browser WS hello p95 > 100 ms (≈ 30× baseline; symptom of TermHub
  state-machine contention or a slow consumer holding the bridge lock).
- Reconnect time after disrupt > 30 s (≈ 10000× baseline; suggests
  a hard failure of session re-attach rather than a latency blip).
- Hijack conflict counter rate > 10/min sustained (broken client
  retry policy, or a malicious client probing for hijack).
- WS upgrade rejected by origin allowlist > 100/hour (someone is
  actively scanning the WS surface from a disallowed origin — could
  be a stale tab or a real probe).
- HTTP 5xx rate > 0.1% over a 5-min window.
- Rollback drill in staging fails (schedule this separately; alert on
  non-zero exit code).

Each alert should link to the relevant section in
[`runbook.md`](runbook.md).

## How to refresh

Use an isolated, loopback-only test server with a disposable session.
The [load probe](../../scripts/load_profile.py) and [restart drill](../../scripts/rollback_drill.py)
send trusted headers when given `--principal`. The default example server
uses `dev_token` and will not accept those headers as authentication.
Use a dedicated header-auth lab with the default header names. Never expose
an endpoint that trusts caller-supplied identity headers publicly.

Set `BASE_URL` and `SESSION_ID` to the lab URL and disposable session.
Check `/readyz` first. The second command restarts the session.

```bash
uv run python scripts/load_profile.py \
  --base-url "$BASE_URL" --worker-id "$SESSION_ID" \
  --principal probe --role admin --concurrency 5 --rounds 5

uv run python scripts/rollback_drill.py \
  --base-url "$BASE_URL" --session-id "$SESSION_ID" \
  --principal probe --role admin --out-dir artifacts/rollback-drill
```

Save the load probe output alongside the drill artifacts for review.
Compare the same metrics across runs. A fast hello alone does not
establish snapshot delivery or command round-trip latency.
