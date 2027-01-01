#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Capture the local release wheels, never the user's globally installed uterm.
set -euo pipefail
umask 077
work=$(mktemp -d "${TMPDIR:-/tmp}/uterm-walkthrough.XXXXXXXX")
trap 'rm -rf "${work:?}"' EXIT
root=$(pwd)
wheels=${ONBOARDING_WHEELS:-"$root/dist"}
wheels=$(cd "$wheels" && pwd)
version=$(cat VERSION)
unset PYTHONPATH VIRTUAL_ENV UV_PROJECT_ENVIRONMENT
export UV_OFFLINE=1 UV_PYTHON_DOWNLOADS=never
UV_CACHE_DIR=$(uv cache dir)
export UV_CACHE_DIR
export HOME="$work" XDG_CACHE_HOME="$work/cache" XDG_CONFIG_HOME="$work/config"
export UTERM_DEV_TOKEN_PATH="$work/dev_token"
printf '\033[1;36muTerm  /  first local session\033[0m\n\n'
printf 'Build %s  ·  installed from local Python wheels\n' "$version"
printf '  Creating an empty environment with uv venv\n'
uv export --frozen --all-packages --no-emit-workspace --no-dev --no-hashes \
    --output-file "$work/constraints.txt" >/dev/null
cd "$work"
uv venv --quiet --no-project --python "$(command -v python)" venv
printf '  Installing provide-uterm-server[cli] and its dependencies\n'
uv pip install --quiet --python venv/bin/python --constraints constraints.txt \
    --find-links "$wheels" \
    "$wheels"/provide_uterm_server-"$version"-*.whl \
    "provide-uterm-server[cli]==$version"
uv pip check --quiet --python venv/bin/python
venv/bin/python -I -c 'from importlib.metadata import version; print("  Installed server", version("provide-uterm-server"))'
sleep 1
venv/bin/python -I -u "$root/scripts/check_onboarding.py" --backend python --cli venv/bin/uterm
sleep 3
