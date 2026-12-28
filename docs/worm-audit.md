# WORM Audit Chain — Operator Guide

The Python server can append a hash-linked JSONL file alongside its ordinary
audit events. The local file is tamper-evident. Write-once retention requires
separate storage controls. See the [on-call runbook](operations/runbook.md)
and [recording data handling](operations/recording-data-handling.md) for the
separate session history.

## What the chain guarantees

With the chain enabled, `audit_event(...)` attempts to append one record per action. Each record carries

- a **monotonic sequence number** (`seq`, strictly +1 per record),
- a wall-clock and a monotonic timestamp,
- the action plus principal / session / source-IP / detail, and
- a **`prev_hash`** linking it to the previous record's `record_hash`
  (sha256 over the record's canonical payload).

The [verifier](../packages/provide-uterm-server/src/provide/uterm/server/audit_chain.py)
checks sequence continuity, links and record hashes. Check a stable copy
against the sequence number and hash saved independently for that exact copy.

```bash
uterm audit verify /var/log/uterm/audit.log \
  --expected-seq "$SAVED_SEQ" --expected-hash "$SAVED_HASH"
```

The [CLI](../packages/provide-uterm-server/src/provide/uterm/cli/audit.py)
prints `OK:` and exits 0 on success. A failed check prints `TAMPERED:`
with a reason and sequence and exits 1. Investigate the reason before
attributing it to deliberate changes. Supplying only one flag exits 2.
Omitting both checks internal consistency alone. A shorter valid prefix or
an entirely rewritten, consistently linked file can pass that check.

## The file sink

The chain writes to a single append-only JSONL file:

- created `0600` if absent, and **tightened to `0600`** on every append even if
  it pre-existed with looser permissions (an audit log must never be
  world-readable),
- opened with `O_APPEND` and synced with `fsync` on each successful append.

Synchronous disk writes can delay requests. An append failure logs
`audit_chain_append_failed` and lets the action continue. Alert on that event
because the history may be incomplete.

## The control-plane head — cross-restart anti-rollback

The verifier alone cannot detect **end-truncation** (an attacker who deletes the
last N records leaves a *shorter but still internally-valid* chain). To catch
that across restarts, the server persists the chain **head** (`seq`, hash) into
the durable control plane:

- A periodic background task checkpoints `chain.seq` / `chain.last_hash` into the
  control plane (monotonic — the head can never move backwards).
- On clean shutdown the final head is flushed.
- **On startup** the server verifies the on-disk log against the persisted head.
  The expected head must match **exactly**. A valid file ahead of the last
  checkpoint after an abrupt stop can also raise a mismatch. The in-memory
  control plane cannot retain a head across a process restart.

When startup detects a mismatch (or an internally-broken file) it emits:

- a **`CRITICAL` log** line: `audit_chain_integrity_alarm reason=... first_bad_seq=...`, and
- an **`audit.chain_integrity_alarm` audit event** for configured monitoring.

The [startup path](../packages/provide-uterm-server/src/provide/uterm/server/app/factory_components.py)
continues after the alarm and uses the head returned by verification,
falling back to genesis when no head is available. It does not repair history.

**Alert on the integrity alarm.** Preserve the file, checkpoint and independent
copy. Compare them before resuming normal operations. Check for interrupted
checkpointing, missing files and unexpected changes.

A brand-new deployment (no persisted head **and** no file yet) is the legitimate
genesis case and does **not** raise a false alarm.

## Enabling it

```toml
[audit]
chain_enabled = true
chain_file = "/var/log/uterm/audit.log"
```

`chain_enabled = true` without `chain_file` is rejected at config-load time
(a chain with nowhere to write is a misconfiguration, not a silent no-op). The
chain is **opt-in and default-disabled**; when disabled, the security-posture
self-report surfaces a compliance warning
(`audit log is not tamper-evident (audit.chain_enabled=false)`).

## Independent retention

Forward records to separately administered immutable storage with a retention
policy appropriate to the deployment. Protect the corresponding sequence and
hash independently. Verify exported copies as part of the operator workflow.
The local startup check compares the file to the control-plane checkpoint.
It does not contact or reconcile an external archive.

## Anchoring

Calling `AuditChain.anchor()` appends a checkpoint record of the preceding
head. The Python server does not provide automatic external countersigning
or coordinate a single chain across multiple instances.
