#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# provide-uterm — Go language server image
#
# Build (from repo root):
#   docker build -f docker/Dockerfile.go -t provide-uterm-server-go .
#
# Run (fails closed until a real config is mounted — same as Dockerfile.server):
#   docker run --rm -p 27781:27780 provide-uterm-server-go
#   docker run --rm -p 27781:27780 \
#     -v /path/to/my.toml:/etc/uterm/server.toml:ro \
#     provide-uterm-server-go
#
# Wire-compatible with the Python reference server on the multi-backend contract.
# Browser SPA is baked at /frontend (same Vite build as Python image).
#

ARG GO_IMAGE=golang:1.27-trixie
ARG NODE_IMAGE=node:26-slim

# ---- frontend-build --------------------------------------------------------
FROM ${NODE_IMAGE} AS frontend-build

WORKDIR /src
COPY package.json package-lock.json ./
COPY packages/provide-uterm-frontend/package.json packages/provide-uterm-frontend/package.json
COPY packages/provide-uterm-app/package.json packages/provide-uterm-app/package.json
# provide-uterm-app depends on the provide-uterm-ts workspace; --ignore-scripts
# skips node-pty's node-gyp build. See Dockerfile.server for the rationale.
COPY packages/provide-uterm-ts/package.json packages/provide-uterm-ts/package.json
RUN npm ci --ignore-scripts
COPY scripts/ scripts/
COPY packages/provide-uterm-frontend/ packages/provide-uterm-frontend/
COPY packages/provide-uterm-app/ packages/provide-uterm-app/
COPY packages/provide-uterm-ts/ packages/provide-uterm-ts/
RUN npm run build:frontend

# ---- build -----------------------------------------------------------------
FROM ${GO_IMAGE} AS build

WORKDIR /src

# Module root lives under packages/provide-uterm-go (own go.mod).
COPY packages/provide-uterm-go/go.mod packages/provide-uterm-go/go.sum ./
RUN go mod download

COPY packages/provide-uterm-go/ ./
RUN CGO_ENABLED=0 GOOS=linux go build -trimpath -ldflags="-s -w" -o /out/uterm ./cmd/uterm

# ---- runtime ---------------------------------------------------------------
# CA certificates, /tmp, time zones and a non-root user: no libc, no shell, no
# package manager. Outbound TLS verifies against those certificates, and a
# capturing PTY session keeps its socket under /tmp.
FROM gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5

COPY --from=build /out/uterm /uterm
COPY --from=frontend-build \
    /src/packages/provide-uterm-server/src/provide/uterm/server/frontend/ \
    /frontend/
# Fail-closed placeholder config (JWT placeholders rejected until replaced).
# Prefer mounting a real file at /etc/uterm/server.toml (directory mount works
# more reliably across Docker Desktop share roots than file-on-file binds).
COPY docker/server.toml /etc/uterm/server.toml

EXPOSE 27780
USER 65532:65532

ENTRYPOINT ["/uterm", "server", "--config", "/etc/uterm/server.toml", "--frontend-dir", "/frontend", "--host", "0.0.0.0", "--port", "27780"]
