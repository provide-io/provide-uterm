#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Assert docker/docker-compose.yml has a service for every language server, and
# mounts their config as a directory. A file-on-file bind of server.toml often
# fails on Docker Desktop with OCI "not a directory".
#
# Usage (from repo root): bash ci/check_compose_inventory.sh
set -euo pipefail

compose=(docker compose -f docker/docker-compose.yml)

services="$("${compose[@]}" config --services)"
printf '%s\n' "${services}"
for service in server server-go server-csharp server-rust server-typescript; do
  if ! grep -qx "${service}" <<<"${services}"; then
    echo "FAIL: compose has no ${service} service" >&2
    exit 1
  fi
done

config="$("${compose[@]}" config)"
if ! grep -q 'target: /etc/uterm$' <<<"${config}" || ! grep -q 'etc-uterm' <<<"${config}"; then
  echo "FAIL: compose config missing /etc/uterm directory mount" >&2
  exit 1
fi
if grep -q 'target: /etc/uterm/server\.toml' <<<"${config}"; then
  echo "FAIL: compose binds a file onto /etc/uterm/server.toml" >&2
  exit 1
fi
