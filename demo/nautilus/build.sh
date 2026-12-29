#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
set -euo pipefail
src="$(cd "$(dirname "$0")" && pwd)"
dest="${1:?provide an output folder}"
"${PYTHON:-python3}" "$src/loops.py" "$dest"
cp -f "$src/compare.css" "$dest/compare.css"
pandoc -s -f gfm -t html5 --metadata pagetitle='Nautilus · session identity' --css compare.css "$src/comparison.md" -o "$dest/comparison.html"
