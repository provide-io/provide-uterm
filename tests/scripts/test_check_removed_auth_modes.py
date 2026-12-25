#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

import pytest

_SCRIPT_PATH = Path(__file__).resolve().parents[2] / "scripts" / "check_removed_auth_modes.py"
_spec = importlib.util.spec_from_file_location("check_removed_auth_modes", _SCRIPT_PATH)
assert _spec is not None and _spec.loader is not None
checker = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = checker
_spec.loader.exec_module(checker)


def _find(tmp_path: Path, name: str, text: str) -> list[str]:
    path = tmp_path / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    violations: list[str] = checker.find_violations(tmp_path, [name])
    return violations


@pytest.mark.parametrize(
    ("name", "text", "line"),
    [
        ("scripts/demo.py", 'x = 1\nconfig.auth.mode = "dev"  # type: ignore\n', 2),
        ("scripts/demo.py", "config.auth.mode = 'none'\n", 1),
        ("scripts/demo.py", 'AuthConfig(\n    mode="dev",\n)\n', 2),
        ("scripts/demo.py", '{\n  "auth": {"mode": "dev"},\n}\n', 2),
        ("scripts/demo.py", 'C = """\n[server]\nport = 1\n[auth]\nmode = "dev"\n"""\n', 5),
        ("scripts/demo.py", 'start_server(auth_mode="none")\n', 1),
        ("docker/server.toml", '[auth]\n# local\njwt_issuer = "x"\nmode = "dev"\n', 4),
        ("docker/server.toml", 'auth = { mode = "none" }\n', 1),
        ("docker/compose.yml", 'services:\n  cf:\n    environment:\n      AUTH_MODE: "dev"\n', 4),
        ("docker/compose.yml", "auth:\n  issuer: x\n  mode: dev\n", 3),
        ("docker/Dockerfile.cf", "ENV AUTH_MODE=dev\n", 1),
        ("ci/run.sh", "wrangler dev --var AUTH_MODE:none --port 1\n", 1),
        ("packages/worker/.dev.vars.example", "AUTH_MODE=dev\n", 1),
    ],
)
def test_a_removed_mode_is_found(tmp_path: Path, name: str, text: str, line: int) -> None:
    assert _find(tmp_path, name, text) == [f"{name}:{line}"]


@pytest.mark.parametrize(
    ("name", "text"),
    [
        ("scripts/demo.py", 'config.auth.mode = "dev_token"\n'),
        ("scripts/demo.py", 'if config.auth.mode == "dev":\n    raise SystemExit\n'),
        ("scripts/demo.py", 'config.security.mode = "dev"\nSecurityConfig(mode="dev")\n'),
        ("docker/server.toml", '[auth]\nmode = "jwt"\n\n[security]\nmode = "dev"\n'),
        ("docker/compose.yml", "auth:\n  mode: jwt\nsecurity:\n  mode: dev\n"),
        ("docker/compose.yml", 'AUTH_MODE: "dev_token"\n'),
        ("docs/security.md", 'auth.mode = "dev" was removed\n'),
        ("packages/x/tests/test_auth.py", 'AuthConfig(mode="dev")\n'),
        ("packages/x/serverauth/startup_test.go", 'auth_mode = "dev"\n'),
    ],
)
def test_what_is_valid_or_not_shipped_is_left_alone(tmp_path: Path, name: str, text: str) -> None:
    assert _find(tmp_path, name, text) == []


def test_no_shipped_script_or_config_sets_a_removed_mode(capsys: pytest.CaptureFixture[str]) -> None:
    assert checker.main() == 0, capsys.readouterr().err
