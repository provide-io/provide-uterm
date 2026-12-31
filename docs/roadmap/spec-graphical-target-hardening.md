# Graphical target policies

**Proposal** · [Roadmap](README.md)

The [Go target model](../../packages/provide-uterm-go/graphical/target.go)
describes memory, RFB and litevirt targets. It includes endpoint validation
and certificate references. The design below proposes common connection
policies across connectors. Each policy needs a test at the point where the
connector enforces it.

## Requirements

### Transport trust

| Field | Values / default | Rule |
|---|---|---|
| `tls_mode` | `disabled` \| `tls` \| `mtls`, default `tls` | Rejects the combination it cannot honour |
| `expected_server_name` | optional identity | Verified against the presented certificate |

Validation rules from the archived branch, worth keeping:

- `tls_mode = disabled` must reject `ca_secret_ref` or `expected_server_name` —
  material that implies verification cannot sit on a target that does none.
- Client cert/key refs are only meaningful when `tls_mode = mtls`.
- `mtls` requires **both** the client cert and key, never one.

### Authorization and reachability

| Field | Default | Meaning |
|---|---|---|
| `minimum_role` | `viewer` (of `viewer` \| `operator` \| `admin`) | Authorization floor to attach to this target |
| `allowed_vm_patterns` | `["*"]`, must be non-empty | Which VM names the target may address (litevirt) |
| `allowed_cidrs` | `[]` | Endpoint must resolve inside one of these ranges |

`allowed_cidrs` is the anti-SSRF control and the most valuable item here. Note
the empty default means "unconstrained" — a deployment-visible decision worth
revisiting, since a safe default would be a deny-list posture instead.

### Resource bounds

Defaults recovered from the archived branch:

| Field | Default |
|---|---|
| `max_framebuffer_width` / `max_framebuffer_height` | `8192` |
| `max_rectangles` | `4096` |
| `max_clipboard_bytes` | `1 MiB` |
| `max_pixel_allocation_bytes` | `256 MiB` |
| `max_grpc_message_bytes` | `16 MiB` |

`max_pixel_allocation_bytes` is the one that actually bounds memory:
width × height × bytes-per-pixel is attacker-influenced, and the individual
dimension caps do not bound their product.

### Timeouts

`connect` / `handshake` (10s), `read` / `write` (30s), `shutdown` (5s). All must
be positive. Per-phase rather than a single deadline, so a stalled handshake is
distinguishable from a slow session.

### Audit

`audit_labels` — operator-supplied key/value pairs emitted with target-scoped
audit records, so console access can be attributed to a deployment's own
taxonomy.

## Scope

The archived branch stopped at the model. The work that remains is the half that
matters:

1. Add the fields to `graphical.Definition` (Go) and the canonical C#
   `GraphicalTargets.cs`, with the validation rules above.
2. Extend `cp_graphical_targets` (schema v0004) — mirrored verbatim between the
   Python and Go sources, per the existing byte-parity requirement in
   `packages/provide-uterm-go/controlplane/sqlite/schema.go`.
3. **Enforce at the dial path** — `vnc/`, `transports/`, and the litevirt client:
   - resolve the endpoint and check it against `allowed_cidrs` *before*
     connecting, re-checking after resolution to close the DNS-rebinding window;
   - apply `tls_mode` / `expected_server_name` when building the TLS config;
   - reject a framebuffer whose geometry or pixel allocation exceeds the caps,
     at the point the far side declares it;
   - apply the per-phase timeouts.
4. Gate attach on `minimum_role` in the graphical REST handlers alongside the
   existing capability + tenant-scope check.

## Verification

Pair each setting with a test of its observable effect during connection,
attachment or frame handling. A configuration round trip verifies storage
only. Document supported connectors individually in the [runtime comparison](../protocol-matrix.md).
