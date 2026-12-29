#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""No test run may write the developer's own ``~/.cache/uterm/dev_token``."""

from __future__ import annotations

import os
import runpy
import subprocess  # nosec
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
MODULE = ROOT / "scripts" / "dev_token_isolation.py"

#: Every directory pytest is pointed at by run_all_tests.py or CI.
TEST_ROOTS = (
    "packages/provide-uterm/tests",
    "packages/provide-uterm-annotation/tests",
    "packages/provide-uterm-server/tests",
    "packages/provide-uterm-client/tests",
    "packages/provide-uterm-platform/tests",
    "packages/provide-uterm-cloudflare/tests",
    "tests/conformance",
    "tests/scripts",
)

#: Loaded by ``-p`` ahead of the conftests; says where the token would go once
#: every module of the root has been imported.
PROBE = """
import os
def pytest_collection_finish(session):
    print("TOKEN_PATH=" + os.environ.get("UTERM_DEV_TOKEN_PATH", "<unset>"))
"""


def _clean_env(home: Path) -> dict[str, str]:
    env = {k: v for k, v in os.environ.items() if k not in {"UTERM_DEV_TOKEN_PATH", "MUTANT_UNDER_TEST"}}
    return {**env, "HOME": str(home), "USERPROFILE": str(home)}


@pytest.mark.parametrize("root", TEST_ROOTS)
def test_collecting_a_test_root_leaves_the_default_token_alone(root: str, tmp_path: Path) -> None:
    home = tmp_path / "home"
    home.mkdir()
    (tmp_path / "token_probe.py").write_text(PROBE, encoding="utf-8")
    env = _clean_env(home)
    env["PYTHONPATH"] = os.pathsep.join(filter(None, [str(tmp_path), env.get("PYTHONPATH")]))
    completed = subprocess.run(  # nosec
        [sys.executable, "-m", "pytest", "--collect-only", "-q", "--no-cov", "-p", "token_probe", root],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=600,
        check=False,
    )
    assert not (home / ".cache" / "uterm").exists(), completed.stdout[-2000:]
    reported = [line for line in completed.stdout.splitlines() if line.startswith("TOKEN_PATH=")]
    assert len(reported) == 1, completed.stdout[-2000:] + completed.stderr[-2000:]
    assert "uterm-dev-token-" in reported[0]


def test_a_path_the_shell_exported_is_replaced(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", "/home/somebody/.cache/uterm/dev_token")
    chosen = runpy.run_path(str(MODULE))["isolate_dev_token"]()
    assert os.environ["UTERM_DEV_TOKEN_PATH"] == str(chosen)
    assert chosen.parent.name.startswith("uterm-dev-token-")


def test_a_temporary_path_is_kept(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setenv("UTERM_DEV_TOKEN_PATH", str(tmp_path / "dev_token"))
    assert runpy.run_path(str(MODULE))["isolate_dev_token"]() == tmp_path / "dev_token"


@pytest.mark.parametrize("change", ["create", "rewrite", "nothing"])
def test_the_session_guard_sees_a_write(change: str, monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    token = tmp_path / ".cache" / "uterm" / "dev_token"
    if change != "create":
        token.parent.mkdir(parents=True)
        token.write_text("theirs", encoding="utf-8")
        os.utime(token, ns=(1, 1))
    monkeypatch.setattr(Path, "home", lambda: tmp_path)
    monkeypatch.delenv("MUTANT_UNDER_TEST", raising=False)
    guard = runpy.run_path(str(MODULE))["default_dev_token_untouched"]()
    next(guard)
    if change == "nothing":
        assert next(guard, "done") == "done"
        return
    token.parent.mkdir(parents=True, exist_ok=True)
    token.write_text("ours", encoding="utf-8")
    with pytest.raises(AssertionError, match="changed during this test session"):
        next(guard)


def test_every_script_that_starts_a_server_redirects_first() -> None:
    starts = ("create_server_app(", '"uterm", "server"', '"provide.uterm.cli", "server"')
    scripts = [
        *(ROOT / "scripts").rglob("*.py"),
        *(ROOT / "demo").rglob("*.py"),
        *(ROOT / "conformance" / "live").rglob("*.py"),
    ]
    # These start a server only through the pytest or driver process they spawn.
    runners = {"run_all_tests.py", "run_mutation_gate.py", "run_pytest_gate.py", "__main__.py"}
    missing = [
        str(path.relative_to(ROOT))
        for path in scripts
        for text in (path.read_text(encoding="utf-8"),)
        if (path.name in runners or any(marker in text for marker in starts))
        and "isolate_dev_token" not in text
        and "UTERM_DEV_TOKEN_PATH" not in text
    ]
    assert missing == []
