# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Shared with release governance. Development commit aeb19a10f documented
# CVE-2026-137940 as inapplicable here because we do not use PIL.ImageMath.
# Keep this scoped to the exact lock. Fail closed on any grep error or new use.
audit_with_pillow_policy() {
  local version status=0
  version=$(awk '/^name = "pillow"$/ {getline; print $3}' uv.lock)
  git grep -q -F ImageMath -- '*.py' '*.pyi' '*.ipynb' || status=$?
  if [[ "$version" == '"13.0.0"' && "$status" == 1 ]]; then
    printf '%s\n' 'Pillow 13.0.0 exception for CVE-2026-137940 (no ImageMath references)' >&2
    set -- "$@" --ignore-vuln CVE-2026-137940
  fi
  "$@"
}
