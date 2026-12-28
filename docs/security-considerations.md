# Beyond the test suite: security considerations for v0.4.0

Last verified: 2026-06-01.

> **Status (2026-06-01):** A post-2026-05-25 enterprise-hardening body
> landed several controls this checklist previously listed as deferred or
> spec'd: a default recording-redaction ruleset (on by default), a sha256
> WORM audit chain + `uterm audit verify` CLI, a connector-egress/SSRF
> chokepoint, and webhook-IdP response-signature verification + replay
> protection. The affected rows below have been updated.

Tests prove behaviour is correct in expected inputs. They don't tell you
whether the **deployment posture** is correct, whether a **supply-chain
compromise** would be detected, what an **abusive client** looks like, or
how the system **fails closed**. This checklist enumerates the
non-test-suite gates worth thinking through before promoting the
``v0.4.0`` line from RC to GA.

The columns map to:

- **Layer** — what part of the stack it lives in
- **Item** — the concern
- **Current** — what's already shipping (`✅` done; `⚠` partial; `❌` not done; `—` n/a)
- **Note** — link, code path, or next step

## 1. Supply chain — what you ship

| Item | Current | Note |
|---|:---:|---|
| Dependency vulnerability scan in CI | ✅ | `🛡️ Release Governance` workflow runs `pip-audit` on every push to main/rc; transitive deps audited. |
| Dependency lock file checked in | ✅ | `uv.lock`; `uv lock --check` runs in `capture_rc_baseline.sh`. |
| SBOM (CycloneDX) on every artifact | ✅ | `artifacts/release-governance/sbom.json` regenerated each governance run. |
| Reproducible build flags | ✅ | `.github/workflows/release.yml` pins `SOURCE_DATE_EPOCH` from the commit timestamp before `uv build`. |
| Wheel signing (Sigstore keyless) | ✅ | `cosign sign-blob` in CI; bundles uploaded as workflow artifacts. Local runs skip-with-notice (no OIDC). |
| SBOM signing | ✅ | `scripts/release_governance_check.sh` signs `sbom.json` and `pip-audit.txt` with `cosign sign-blob` bundles. |
| SLSA provenance attestation | ✅ | `.github/workflows/release.yml` emits SLSA Level 3 provenance via `slsa-github-generator` and uploads `.intoto.jsonl`. |
| Lockfile poisoning / dependency confusion | ⚠ | `uv` uses PyPI by default; private packages aren't published yet. When they are, set an index priority policy in `pyproject.toml` (`tool.uv.sources`) and audit the resolver output. |
| Renovate / Dependabot weekly bumps | ✅ | Configured in `.github/dependabot.yml` for pip, npm workspaces, and GitHub Actions on a weekly cadence. |
| Typosquatting protection | ⚠ | First-time dep introduction has no review gate. Recommendation: pre-commit hook running `pip-audit --strict` against the proposed lockfile. |

## 2. Code-level static analysis

| Item | Current | Note |
|---|:---:|---|
| Ruff (E/W/F/I/N/UP/B/C4/SIM/TCH/PTH/DTZ/S/ARG/RUF) | ✅ | Clean on source tree as of `59fa664`. |
| Bandit at `-ll` (medium+) | ✅ | Two flagged issues resolved at the source in `f6e0080` (MD5 `usedforsecurity=False`, JWKS scheme preflight). |
| mypy strict | ⚠ | Clean on `provide-uterm`. ~186 pre-existing errors on `provide-uterm-server` (mostly missing `__all__` exports, untyped async wrappers, deprecated `Any` returns). Tracked as known tech debt. |
| ty (additional type checker) | ✅ | Clean after the `setattr`/`cast` fixes in `provide.uterm.ai.auth`. |
| Mutation testing (mutmut) | ⚠ | 87.50% kill rate on `auth.py` after this RC pass (up from 70.65%). 23 survivors remain; need `mutmut show <id>` inspection. |
| Semgrep / CodeQL / Sonar | ✅ | CodeQL is wired in `.github/workflows/codeql.yml` for Python + JavaScript/TypeScript with the `security-and-quality` query pack. |
| Secret detection (detect-secrets) | ✅ | `.pre-commit-config.yaml` runs `detect-secrets-hook --baseline .secrets.baseline --no-verify`. |
| Hardcoded credential audit | ✅ | `bandit -ll` clean; no high-confidence findings. |
| `nosec` / `# noqa` annotation hygiene | ✅ | All orphan annotations resolved at the source. |

## 3. Authentication & authorization

| Item | Current | Note |
|---|:---:|---|
| Pluggable authorization (LocalProvider / WebhookProvider) | ✅ | `provide.uterm.bridge.authorization`. |
| RBAC roles (viewer / operator / admin) | ✅ | Enforced via hijack lease and webhook policy gate. |
| JWT signature validation (cloudflare) | ✅ | `provide.uterm.cloudflare.auth.jwt`; with this RC also preflight-rejects non-http(s) JWKS schemes. |
| JWT expiry + nbf enforcement | ⚠ | Confirm `pyjwt` is invoked with `options={"verify_exp": True, "verify_nbf": True}` at every call site. |
| Session timeouts on idle | ⚠ | Hijack leases time out via transfer manager. Browser WS sessions: confirm idle eviction. |
| Tunnel token rotation | ✅ | In-memory, IP-bound, time-rotated (`docs/roadmap/feature-roadmap.md`). |
| Tunnel token in URL params | ⚠ | If tokens ever appear in URLs (vs Authorization header) they leak through Referer / proxy logs. Audit. |
| Logging in over SSH | ✅ | `uterm gateway` takes registered public keys only, no password and no keyboard-interactive answer; the server judges every login by a pass that the gateway signs (`docs/decisions/ard-ssh-gateway-login.md`). |
| Anonymous mode | ✅ | Server-side `auth.mode="dev"` and `"none"` are removed. Local development uses `dev_token`, which mints a local JWT and still exercises JWT auth. |
| Command approval workflow (dangerous-command gate) | ✅ | Buffered hold + resume implemented; webhook approval delegated. |
| Webhook-IdP response-signature verification | ✅ | `WebhookIdentityProvider` verifies the IdP response HMAC by default (`auth.webhook_idp_require_signed_response=true`); fails closed at config-load without a secret. |
| Webhook-IdP response replay protection | ✅ | Always-on bounded per-instance replay cache, plus optional per-request nonce binding (`auth.webhook_idp_require_response_nonce`, default off). |
| Sessions belong to a tenant | ✅ | Whoever is of a tenant reaches the sessions, connection profiles, ended sessions, held commands and fan-out groups of that tenant alone, the admins of it included; see [below](#sessions-belong-to-a-tenant). Asked ahead of the authorization provider, so none can let anybody else in (`AuthorizationService.belongs`). |
| Admin-only connector | ✅ | Whatever `ushell` fetches, it fetches with the server's own reach. Only an admin makes, sees, watches or drives such a session, whoever owns it and whatever its visibility; a tunnel link never opens one (`AuthorizationService.can_use_connector`). |
| Programs on the server | ✅ | A `pty` session runs a program with the server's own account, and a `pty_capture` session reads a socket with it. Only an admin of the server, who is of no tenant and not limited to one session, makes such a session or changes its `connector_config`: over `POST /api/sessions`, `POST /api/connect`, `PATCH /api/sessions/{id}` and the connection profiles, so also through MCP and the CLI, which use these. Everybody else gets a 403 before the configuration is looked at, a tenant's admin and the owner included; a link does not help, and a policy engine can refuse an admin but let nobody else in. To give people a terminal on the server, an admin makes the session, or the configuration does: watching, typing, restarting and sharing are as for every other session. **Whoever may type into a `pty` session, its owner or the holder of a control link, runs what they like there as the server's account** (or as the user that the session names with `username` or `run_as`), so give nobody that right whom you would not give a shell on the server (`AuthorizationService.can_run_programs`, corpus `hostprograms`). |
| `ushell` egress / SSRF filtering | Optional | `security.ushell_block_private_addresses` (default off: an admin reaches whatever the server does) keeps `fetch`, `render` and `cast` to the internet: loopback, private, link-local and metadata addresses are refused, for every address a name resolves to and for each redirect, and the requests leave through `security.egress_proxy_url` if it is set. In a cloud the metadata address (`169.254.169.254`) hands out the credentials of the machine to whoever asks from it, so switch the setting on there. See `conformance/EGRESS_GUARD.md` §8. |

### Sessions belong to a tenant

A session and a connection profile store the `tenant_id` of whoever makes them.
The server sets it, from the sign-in (`auth.jwt_tenant_claim`,
`auth.tenant_header`, an API key's tenant, or `tenant_id` in the answer of an
identity webhook); a request that names one is refused with 422. The setting may
be the path to a claim below others, as `custom.tenant_id`, which is where
Cloudflare Access puts what an identity provider says; so may
`auth.jwt_roles_claim` and `auth.jwt_scopes_claim`. A claim whose whole name is
what is left of the path comes first.

- A name means somebody within a tenant: an owner is the same subject of the
  same tenant. So are the holder of a lease, whoever a connection counts for,
  the people shown in a session, and the maker of a fan-out group and those it
  is granted to. What asks or tells of somebody names the tenant beside them:
  the audit log and the request to a policy webhook have `tenant_id`, that of
  the person, and `session_tenant_id`, that of the session. For a fan-out, whose
  members may be of several, the request has `session_tenant_ids` in its
  `metadata`. A command that waits for approval names both of who typed it,
  `submitter_id` and `submitter_tenant_id`: nobody decides their own command,
  and their namesake in another tenant is somebody else.
- Whoever has a tenant reaches what is of it, and nothing else, whatever their
  role and whatever a session's visibility: `operator` means the operators of
  the tenant, and `shared` everybody of it.
- Whoever has none reaches what has none. An **admin without a tenant**
  administers the whole server: every session and profile, and everybody's SSH
  keys. Give nobody the role without a tenant who is the admin of one tenant.
- A `public` session may be watched by anybody: its state, screen and events,
  its pages and its terminal, as a viewer. Whoever is not of its tenant gets no
  recording of it, starts nothing in it, and is not among those who are present:
  neither side sees the other.
- Whoever watches it from outside its tenant is not told of the people in it.
  Its record says no owner. Its events come without who did it (`owner` and
  `principal` in their `data`), wherever they are read, and those about a
  command that waits for a decision do not come at all; nor do such frames, that
  a command was rejected, or whose command a fan-out group sent. Words that somebody typed or wrote stay as they
  are. A webhook is registered from within the tenant and gets everything.
- A share or control link, and a token made for a share of one session
  (`share:{session}:...`), are good for that session in any tenant.
- What somebody does not reach is answered like an id that there is not (404,
  or for a terminal socket `insufficient privileges`), so an answer does not
  say that there is one in another tenant. The exception is making a session
  under an id that is taken: ids are one namespace, and that is a 409.
- Sessions of the config file take an optional `tenant_id`, and those of PAM
  logins that of `pam.tenant_id`. Without it they belong to no tenant: people
  with one do not reach them, unless they are public. That holds for admins, too.
  Where people sign in with a tenant, name it in the config's sessions, or keep
  an admin without one.
- A worker that no session describes is of no tenant.

`packages/provide-uterm-ts/testdata/tenantaccess_golden.json` has what each
person gets at every door; every implementation is held to it.

### What is open ends with the right to it

A right is checked at the door, and again for as long as something is open that
came through it: a terminal, a graphical console, an event stream, a request
that waits for events or for the screen, a lease taken over HTTP, and the socket
of a tunnel's agent.

- It is judged at once when a share or control link is revoked or rotated, when
  the owner or the visibility of the session changes, and when an API key is
  revoked; at the moment when the link, the API key or the sign-in expires; and
  every 60 seconds, which is how a policy engine that has changed its mind is heard.
  What is open goes on until there is a verdict, which is at once unless a policy
  engine has to be asked, and then when it answers. After the verdict nothing
  more is sent or read. Whoever is only just being let in when something changes
  gets nothing before they are judged by it. SSH keys are looked up every second
  (`docs/decisions/ard-ssh-gateway-login.md`).
- Each kind of thing that is open is judged by its own door. Whoever came with an
  API key and a control link keeps the terminal by the link when the key ends, but
  not a graphical console, which nobody opens with a link alone.
- Whoever has no right left is closed: with **4410** `viewer access revoked` if
  it was a link that gave it, after which a browser does not come back, else
  with **4403**. Whoever has less than before, a lower role or only the sight of
  a public session, is closed with 4403 too, and gets what is left on coming
  back. Whoever has more keeps what they have until they come again.
- The end of a **sign-in** with a JWT, its `exp` and the allowed clock skew, ends
  whatever it opened, also what a link or a policy engine would still allow, with
  **4401** `your sign-in has ended`. Nobody is asked. From that moment the token
  opens nothing more, so whoever comes back needs a new one or comes in with what
  is left, such as a link. A browser comes back by itself with the cookies it has
  then. When it is refused it stops and says that the sign-in has ended. The
  hijack of a terminal is kept for it like any that lost its connection, a lease
  taken over HTTP is given back. Such a lease lasts as long as the newest sign-in of
  the same person that used it, by a heartbeat, a step, something sent, or the
  console's click, type, key and drag. Reading does not count, nor does a request that is
  refused. The same person has the same `iss`, tenant and `sub`, and the newer sign-in
  is the one whose `exp` is later. From then on the lease is held with what that request
  came with, its roles included, so a link that only the sign-in before
  had counts no more. An older sign-in changes nothing.
  Somebody else who uses the lease carries nothing over, and a program that never
  brings a newer sign-in loses it with the first. A viewer whose tokens were revoked gets 4410
  all the same. With an identity webhook the server knows of no end, for the
  webhook is asked at the door only.
- An event stream says why in a last event, `viewer_access_revoked`,
  `access_changed` or `sign_in_ended`. A request that waits is answered 401, 403 or 404, as the
  next one will be. A lease is given back, and the worker goes on.
- A link that is gone takes nothing from whoever needs none, and an API key that
  is gone takes nothing that a link gave.
- A policy engine that gives **no answer** has not said no. It is asked again
  after 1, 2, 4 seconds and so on, at most 60 apart; after 5 minutes without any
  answer what waits for it is closed with 4403 `your access to this session
  cannot be checked`. A no in the meantime counts at once. Whoever comes anew,
  and every keystroke and change that is asked for by itself, is refused as long
  as there is no answer. When a link or an API key is gone and nobody answers
  for the rest, it ends at once.
- A session that is deleted takes its links with it, and what they opened is
  closed. The terminals of other people stay open, and nothing more comes of
  them. When a session is made under the same id, they are closed: it is another
  session.
- The **agent of a tunnel** (`/tunnel/{id}`) has one right, the tunnel's own token.
  When that is revoked or rotated the socket ends at once with **4410** `the token of
  this tunnel is no longer valid`, also long after the token has expired. Nobody is
  asked, and the viewers are told `worker_disconnected`. That the token expires
  (`tunnel.token_ttl_s`, an hour unless set) ends no agent that is there: a program
  that is being shared does not die with it. It lets no other agent in, this one
  neither if it has to connect again, and the links end at that time. `uterm share`
  says at the start until when they let somebody stay. At the door a token that has
  expired, or that is bound to another address, is refused also when a proxy has
  a name for whoever brings it. An agent that came with the token for every
  worker (`auth.worker_bearer_token`) is not ended by any of this.

`packages/provide-uterm-ts/testdata/withdrawn_golden.json` has who has to go
after which change, and how; every implementation is held to it.

## 4. Transport security

| Item | Current | Note |
|---|:---:|---|
| TLS termination guidance | ⚠ | Recommend deployment-time docs: TLS terminator must enforce TLS 1.2+, no SSLv3, prefer AEAD ciphers. |
| HSTS header | ✅ | `SecurityHeadersMiddleware` emits `Strict-Transport-Security: max-age=63072000; includeSubDomains`. |
| CSP header | ✅ | `default-src 'self'; script-src 'self' cdn.jsdelivr.net; ...` |
| X-Frame-Options | ✅ | `DENY`. |
| X-Content-Type-Options | ✅ | `nosniff`. |
| Referrer-Policy | ✅ | `strict-origin-when-cross-origin`. |
| Permissions-Policy | ✅ | camera / mic / geolocation denied. |
| CORS allowlist | ⚠ | Confirm: are cross-origin browser clients in scope? If yes, document the allowlist; if no, ensure CORS is closed by default. |
| WebSocket origin validation | ✅ | `WebSocketOriginMiddleware` enforces same-origin by default and denies cross-origin browser upgrades unless explicitly allowed. |
| Connector egress / SSRF filtering | ✅ | Connector-target validation is centralised at the `SessionRegistry` chokepoint via `assert_session_egress_allowed` (`server/egress.py`) and repeated after runtime connect for SSH, telnet, and websocket peer IPs. Metadata targets are always blocked; private/loopback/link-local targets are blocked when `security.block_private_connector_targets` is enabled (default off). User-supplied `ssh.client_key_path` is rejected so session creators cannot make the server use arbitrary local key files. |
| Webhook egress proxy | Optional | `security.egress_proxy_url` sends every webhook request through one HTTP proxy; `HTTP_PROXY` and the other environment variables are never read. Literal IP targets are still checked here, but host names are resolved by the proxy, which becomes responsible for refusing internal addresses. See `conformance/EGRESS_GUARD.md` §7. |
| Subresource Integrity (SRI) on CDN assets | ✅ | `tests/test_frontend_sri.py` verifies. |
| TLS cert pinning | ❌ | Not implemented. Standard PKI is enough for most deployments; opt-in pinning could be a future feature. |

## 5. Runtime / sandbox

| Item | Current | Note |
|---|:---:|---|
| PTY isolation | ✅ | Per-session PTY; UID mapping via `provide.uterm.platform.uid_map`. |
| Environment of a session's program | ✅ | A `pty` session's program gets `PATH`, `LANG`, `LC_*`, `TZ`, `TERM` and the temporary directory of the server's environment (on Windows also `SYSTEMROOT` and its like), what PAM sets, and the `HOME`, `SHELL`, `USER` and `LOGNAME` of the user it runs as: never a key or token of the server (`pty/environment.py`). To give a session a variable on purpose, name it in the session's `connector_config`, e.g. `env = { EDITOR = "vi" }`. A program that runs as the server's own user can still read the server's environment from the process table (`/proc/<pid>/environ`), so run sessions of people you do not trust with it as another user (`username` or `run_as`). `uterm share` is started by a person in their own shell, and what it runs keeps that person's environment. |
| PAM integration for credential check | ✅ | Optional, off by default; documented in `ard-pty-architecture`. |
| Capability drop after spawn | ⚠ | Confirm `setuid`/`setgid` boundaries on the worker process before connecting the master fd. |
| seccomp profile for worker subprocess | 📋 spec'd | Open-source library spawns workers with the host's full syscall surface by design (portable across macOS/Linux/Windows, debuggable with stock tools). Enterprise-tier seccomp confinement of connector + agent subprocesses (per-connector JSON profiles + `log`/`enforce` modes + post-exec health probe) is a planned commercial feature. |
| Resource limits (memory, file descriptors) | ⚠ | The server has memory baseline calibration; per-session memory caps aren't enforced via `setrlimit`. |
| LD_PRELOAD capture security | ⚠ | The platform-tier `LD_PRELOAD` integration captures stdout/stderr; verify it can't be turned into an exfil channel by a compromised worker. |
| Docker base image (Dockerfile.server) | ⚠ | Uses `python:3.14-slim-trixie`, with pip/setuptools/wheel stripped from the runtime stage's system site-packages. A distroless Python base would shrink the attack surface further. |
| Container image scanning | ✅ | Trivy image scan + SARIF upload + HIGH/CRITICAL gate in `.github/workflows/container-scan.yml`. |

## 6. Recording, audit, replay

| Item | Current | Note |
|---|:---:|---|
| Session recording (JSONL) | ✅ | `provide.uterm.recording`. |
| Pattern-based annotation (anomaly detection) | ✅ | 20 built-in rules (`BUILTIN_RULES`); `PatternDetector`. |
| Credential leak detection in output | ✅ | Bandit rules + redaction patterns in `redaction` module. |
| Recording PII redaction | ✅ | A default secret-redaction ruleset (AWS access/secret keys, GitHub/Slack tokens, JWTs, etc.) ships in `bridge/hub/redaction_defaults.py` (`default_rules()`) and is enabled by default via `recording.redact_sensitive=True`; operators opt out explicitly. |
| Recording encryption at rest | 📋 spec'd | Open-source library writes plaintext JSONL by design. An encrypted-at-rest module (AES-GCM + KMS-backed key resolution + FIPS-mode toggle) is a planned commercial / enterprise-tier feature. |
| Recording retention policy | ⚠ | Local store supports `recording.retention_s` sweep; non-local stores still depend on backend-specific retention controls. |
| Tamper-evident audit log | ✅ | A sha256 hash-chain WORM audit log ships in `server/audit_chain.py` (`AuditChain`, `GENESIS_HASH`, `verify_records`/`verify_audit_log`) with a `uterm audit verify <path>` CLI (`cli/audit.py`) for post-fact verification. The optional HMAC / ed25519 signing tier is a planned commercial / enterprise-tier feature. |
| Immutable storage hooks | ⚠ | Cloudflare DO + SQLite at the edge; on-prem reference server stores locally. |

## 7. Disclosure / response

| Item | Current | Note |
|---|:---:|---|
| `SECURITY.md` at repo root | ✅ | Present at repo root with disclosure channels, response timeline, coordinated disclosure, and scope. |
| Private vulnerability reporting via GitHub | ⚠ | Enable "Private vulnerability reporting" in the repo settings once the canonical repo is public. |
| CVE process | ⚠ | Pick a CNA (GitHub is one) and document who requests CVEs. |
| Coordinated disclosure timeline | ❌ | Common policy: 90-day max before public disclosure. Document. |
| Security advisory format | ❌ | Use `gh advisory create` or GHSA UI; commit to a CVSS score per advisory. |
| Postmortem template | ❌ | Have a postmortem template ready before the first incident, not during it. |

## 8. Operational posture

| Item | Current | Note |
|---|:---:|---|
| Rollback drill | ✅ | `scripts/rollback_drill.py` runs end-to-end; passed in `artifacts/rollback-drill/rollback-drill-20260517-230727.json`. |
| Load profile baseline | ✅ | `scripts/load_profile.py`; this RC measured p99 connect 23.86ms / p99 hello 5.68ms on the reference server. |
| SLO doc | ⚠ | Numbers exist in artifacts; codify in `docs/operations/slo.md` so on-call knows the thresholds. |
| Alerting on hijack-conflict rate | ⚠ | Metrics emit `hijack_conflicts_total`; wire to your monitoring (Prometheus alertmanager / Datadog / Grafana). |
| Rate limiting on hijack acquire | ⚠ | Confirm bucket size + refill rate in the rate limit module. |
| DoS posture | ⚠ | Browser WS hello loop is cheap (5.68ms p99). REST-hijack acquire no longer holds the global hub lock across the worker-pause send, so one backpressured worker can't stall all sessions (`bridge/hub/lease.py`); MCP user/LLM regex is screened for catastrophic backtracking before compile (`ai/patterns.py`). A pattern that a caller gives to choose events or to wait for on a screen is refused if a search with it could take more than 12,000 steps from one place on, and is searched for in at most 8,192 characters (`server/_patterns.py`). One that is taken can still hold the event loop: of 4,400 random patterns, each tried on 14 texts made to be slow, nearly all took below 1.6 s of CPU time and the worst about 3.5 s, on a busy machine. Still confirm no unbounded buffers in control-channel processing. |
| Health endpoint | ✅ | `/api/health` returns 200 with `{"status": "ok"}`. |
| Readiness endpoint | ✅ | Distinct from health; reports `ready: true` only when sessions are loaded. |
| Graceful shutdown | ✅ | Sessions disconnect cleanly on SIGTERM (verified via rollback drill). |
| Resource exhaustion testing | ✅ | Dedicated workflow `.github/workflows/hostile-client.yml` runs burst, oversized-frame, and slow-loris probes with explicit success/failure thresholds and post-probe health checks. |

## 9. Build / CI hardening

| Item | Current | Note |
|---|:---:|---|
| GHA workflow permissions least-privilege | ✅ | Release Governance: `id-token: write` + `contents: read`. Confirm CI workflow has minimal permissions too. |
| OIDC for cloud auth | ✅ | Sigstore uses GHA OIDC; if you ever push to AWS/GCP/Azure from CI, prefer OIDC over long-lived secrets. |
| Branch protection on main / rc/** | ⚠ | The canonical repo should require PR + green CI + signed commits on main. |
| Required reviewers on rc/** | ⚠ | Promote rc/** to be a protected branch with code-owner approval. |
| GHA workflow pinning by SHA | ✅ | Workflows pin third-party actions by full commit SHA. Dependabot keeps action updates current. |
| Restricted GitHub Actions allowlist | ⚠ | Org-level: limit which third-party actions can run. |
| Self-hosted runners | — | Not in scope; using GitHub-hosted. |

## 10. Data handling

| Item | Current | Note |
|---|:---:|---|
| Secrets in environment, not on disk | ✅ | Tunnel tokens are in-memory only. |
| Files with tokens or logins | ✅ | The control-plane database (with its `-wal` and `-shm`), the dev token, the telnet gateway's token and the connection profiles are mode `0600`. One that others may use is put right when the server starts; one of another user is left as it is and named in the log. Windows has no such mode. |
| Secret rotation hooks | ✅ | Token rotation per-session. |
| Encryption in transit | ⚠ | Depends on deployment-time TLS; document. |
| Encryption at rest for recordings | 📋 spec'd | Enterprise tier; see §6 and the referenced monetization spec. |
| Backups | — | Out of scope for the library; consumer concern. |
| Key management for JWT signing keys | ⚠ | If self-signing, document the key-rotation procedure. JWKS endpoint already supports it. |

## What to prioritise first

If you can only do five things before GA:

1. ~~**Wire default redaction rules into the recording pipeline by default** (or an explicit secure mode) so secrets are not persisted in plaintext.~~ *Done — `default_rules()` is enabled by default via `recording.redact_sensitive=True`.*
2. **Add signed SBOM artifacts** (cosign on SBOM) alongside existing wheel/sdist signing.
3. **Ship SLSA provenance attestations** for release artifacts.
4. **Document production branch protections** for the canonical repo (`main` and `rc/**`) and enforce them.
5. **Codify SLOs/runbooks** from existing perf/load artifacts in a dedicated operations doc.

After those, the next tier is reproducible builds (`SOURCE_DATE_EPOCH`) and SBOM signing — both shipped — and codifying the SLO doc. A tamper-evident audit log has since shipped as a sha256 WORM chain (`server/audit_chain.py` + `uterm audit verify`); the remaining heaviest items (the optional HMAC/ed25519 audit-signing tier and worker-process seccomp confinement) are planned commercial / enterprise-tier features; see the table rows above.
