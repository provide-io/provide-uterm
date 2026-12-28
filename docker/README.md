<!--
SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Docker images

The [Compose file](docker-compose.yml) defines three language servers and a
Worker image. For a local Worker, follow the [Wrangler instructions](../packages/provide-uterm-cloudflare/README.md#local-development).
The Compose `cf` service still specifies `AUTH_MODE=dev`, which the
[Worker configuration](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/config.py) rejects.
The [VNC lab](vnc-lab/README.md) runs separately.

| Service | Dockerfile | Host port | Notes |
|---------|------------|-----------|-------|
| `server` | `Dockerfile.server` | **27780** | Python FastAPI reference (SPA baked) |
| `server-go` | `Dockerfile.go` | **27781** | Go `uterm server` (SPA at `/frontend`) |
| `server-csharp` | `Dockerfile.csharp` | **27782** | C# `uterm server` (SPA at `/app/frontend`; **no MCP**) |
| `server-rust` | `Dockerfile.rust` | **27783** | Rust `uterm server` (SPA at `/frontend`) |
| `server-typescript` | `Dockerfile.typescript` | **27784** | TypeScript `uterm-ts server` on Node (SPA at `/frontend`) |
| `cf` | `Dockerfile.cf` | **27788** | Cloudflare Worker |
| Standalone VNC lab | `vnc-lab/Dockerfile` | **5900** plain / **5901** TLS | Lab Xvfb + dual x11vnc (plain + VeNCrypt/ANONTLS) + Chromium |

```bash
# Language servers only
docker compose -f docker/docker-compose.yml up --build server server-go server-csharp

# One language only
docker compose -f docker/docker-compose.yml up --build server-go

# CI/local health smoke (build + curl /healthz for every language)
bash ci/docker_language_smoke.sh
# Subset:
bash ci/docker_language_smoke.sh go csharp
```

## Config: always prefer a **directory** mount

Every language image reads **`/etc/uterm/server.toml`**.

Compose mounts **`docker/etc-uterm/`** (a directory that contains `server.toml`)
onto `/etc/uterm`. That pattern is reliable on Linux CI and Docker Desktop.

**Avoid** file-on-file binds like:

```bash
# Fragile on Docker Desktop — often fails with OCI "not a directory"
-v ./dev-smoke.toml:/etc/uterm/server.toml:ro
```

**Prefer:**

```bash
# Directory mount (compose default)
docker compose -f docker/docker-compose.yml up --build server

# Manual directory mount
mkdir -p /tmp/uterm-etc
cp docker/etc-uterm/server.toml /tmp/uterm-etc/   # JWT smoke config
# or: cp path/to/my.toml /tmp/uterm-etc/server.toml
docker run --rm --init -p 27780:27780 \
  -v /tmp/uterm-etc:/etc/uterm:ro \
  provide-uterm-server-python:local
# curl http://127.0.0.1:27780/healthz  →  {"status":"ok"}
```

Notes:

- Run the servers with an init (`--init`, or `init: true` as in the compose
  file). The server is the container's first process and does not reap the
  orphans of the sessions it hosts, which would stay as zombies.
- Default **baked** image config (`docker/server.toml`) is **fail-closed** JWT
  placeholders — the process may exit until you mount a real/smoke config.
- Smoke config lives at `docker/etc-uterm/server.toml` (JWT + worker bearer for
  `0.0.0.0` binds; Python rejects `dev_token` on non-loopback).
- On macOS Docker Desktop, mount sources under `$HOME` or the project tree if
  `/var/folders` paths are not shared into the VM.

## Vulnerability scanning

CI workflow **Container Scan** (`container-scan.yml`) builds and Trivy-scans:

| Image | Script |
|-------|--------|
| Python | `ci/build_server_image.sh` |
| Go | `ci/build_go_image.sh` |
| C# | `ci/build_csharp_image.sh` |
| Rust | `ci/build_rust_image.sh` |
| TypeScript | `ci/build_typescript_image.sh` |
| Cloudflare | `ci/build_cf_image.sh` |

HIGH/CRITICAL with available fixes fail the gate (`ignore-unfixed: true`).

## Surface parity (not packaging)

Containers make each language runnable the same way. **API/behavior gaps** are
tracked in the [protocol matrix](../docs/protocol-matrix.md). MCP remains **out of scope for C#**.
