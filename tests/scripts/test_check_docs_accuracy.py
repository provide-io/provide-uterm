#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The claims in AGENTS.md are checked, and a missing file is not a passing one.

The package count and the list of auth modes used to be checked only if the file
that states them was there, so renaming that file would have ended both checks
without a word.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import check_docs_accuracy

MODES = ("dev_token", "jwt", "header", "api_key", "webhook")


def _repo(root: Path, agents: str | None) -> Path:
    server = root / "packages/provide-uterm-server/src/provide/uterm/server"
    server.mkdir(parents=True)
    (server / "auth.py").write_text(f"MODES = {MODES!r}\n", encoding="utf-8")
    if agents is not None:
        (root / "AGENTS.md").write_text(agents, encoding="utf-8")
    return root


def _guidance(count: int, modes: tuple[str, ...]) -> str:
    return f"{count} packages under `packages/`\n- Auth modes: {', '.join(f'`{mode}`' for mode in modes)}\n"


def test_guidance_that_is_right_passes(tmp_path: Path) -> None:
    assert check_docs_accuracy._structural_claim_violations(_repo(tmp_path, _guidance(1, MODES))) == []


def test_missing_guidance_is_a_violation(tmp_path: Path) -> None:
    root = _repo(tmp_path, None)
    assert check_docs_accuracy._structural_claim_violations(root) == [
        f"{root / 'AGENTS.md'}: missing, so its package count and auth modes cannot be checked"
    ]


def test_wrong_claims_are_violations(tmp_path: Path) -> None:
    found = check_docs_accuracy._structural_claim_violations(_repo(tmp_path, _guidance(7, MODES[:-1])))
    assert len(found) == 2
    assert "says 7 packages under packages/, found 1 directories" in found[0]
    assert "does not document the 'webhook' auth mode" in found[1]
