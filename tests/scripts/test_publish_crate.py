#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Nothing but a release of this version may reach crates.io.

crates.io never forgets a version, and it was the last registry to join a
workflow that several others already publish from. So the two halves are tested
here: the workflow, for who may start the publish and whom its failure can
reach, and ``ci/publish_crate.sh``, for what it refuses before it asks cargo for
anything. ``cargo`` is a stub throughout; no registry is contacted.
"""

from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path
from typing import Any

import pytest
import yaml

_ROOT = Path(__file__).resolve().parents[2]
_SCRIPT = _ROOT / "ci/publish_crate.sh"
_VERSION = (_ROOT / "packages/provide-uterm-rust/VERSION").read_text(encoding="utf-8").strip()
_RELEASE_ONLY = "github.event_name == 'release' && startsWith(github.event.release.tag_name, 'v')"

#: Records its arguments; `cargo info` answers as $PUBLISHED says.
_CARGO = """#!/usr/bin/env bash
echo "$* token=${CARGO_REGISTRY_TOKEN:-}" >> "${CARGO_LOG}"
[ "$1" != info ] || [ "${PUBLISHED:-no}" = yes ]
"""


def _jobs() -> dict[str, Any]:
    workflow = yaml.safe_load((_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8"))
    return dict(workflow["jobs"])


def _needs(job: dict[str, Any]) -> list[str]:
    needs = job.get("needs", [])
    return [needs] if isinstance(needs, str) else list(needs)


@pytest.fixture
def run(tmp_path: Path) -> Any:
    """Run the script against a stub cargo; returns its result and cargo's calls."""
    stub = tmp_path / "bin" / "cargo"
    stub.parent.mkdir()
    stub.write_text(_CARGO, encoding="utf-8")
    stub.chmod(0o755)
    log = tmp_path / "cargo.log"

    def _run(*args: str, **env: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        log.write_text("", encoding="utf-8")
        path = f"{stub.parent}{os.pathsep}{os.environ['PATH']}"
        result = subprocess.run(
            [str(_SCRIPT), *args],
            env={"PATH": path, "CARGO_LOG": str(log), **env},
            capture_output=True,
            text=True,
            check=False,
        )
        return result, log.read_text(encoding="utf-8").splitlines()

    return _run


# ---------------------------------------------------------------------------
# The workflow
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("name", ["crate-package", "crates-io"])
def test_the_jobs_run_on_a_version_release_and_nothing_else(name: str) -> None:
    assert _jobs()[name]["if"] == _RELEASE_ONLY


def test_no_other_job_waits_for_crates_io() -> None:
    waiting = {name: _needs(job) for name, job in _jobs().items()}
    assert waiting["verify-wheels"] == ["build", "verify-ports"]
    assert waiting["crate-package"] == ["verify-wheels"]
    assert waiting["crates-io"] == ["crate-package"]
    others = {name for name, needs in waiting.items() if {"crate-package", "crates-io"} & set(needs)}
    assert others == {"crates-io"}


def test_only_the_publishing_job_may_ask_for_an_identity() -> None:
    """Building the crate runs its dependencies' build scripts, so that job gets none."""
    jobs = _jobs()
    assert "permissions" not in jobs["crate-package"]
    assert jobs["crates-io"]["permissions"] == {"id-token": "write", "contents": "read"}
    assert jobs["crates-io"]["environment"] == "crates-io"


def test_the_token_is_short_lived_and_reaches_only_the_publish_step() -> None:
    steps = _jobs()["crates-io"]["steps"]
    assert "secrets." not in str(steps)
    holders = [step for step in steps if "steps.crates-io-auth.outputs.token" in str(step)]
    assert [step["run"] for step in holders] == ["ci/publish_crate.sh publish"]
    auth = next(step for step in steps if step.get("id") == "crates-io-auth")
    assert re.fullmatch(r"rust-lang/crates-io-auth-action@[0-9a-f]{40}", auth["uses"])


def test_the_tag_is_checked_before_a_token_is_asked_for() -> None:
    """In the job before it, by a script that checks first whatever it is asked to do."""
    steps = _jobs()["crate-package"]["steps"]
    (step,) = [step for step in steps if "run" in step]
    assert step["run"] == "ci/publish_crate.sh package"
    assert step["env"] == {"RELEASE_TAG": "${{ github.event.release.tag_name }}"}


# ---------------------------------------------------------------------------
# The script
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("mode", ["package", "publish"])
@pytest.mark.parametrize("tag", [None, "", _VERSION, "v0.0.1", f"v{_VERSION}-rc1", "vnc-demo-assets", "main"])
def test_a_tag_that_is_not_this_version_stops_everything(run: Any, mode: str, tag: str | None) -> None:
    env = {} if tag is None else {"RELEASE_TAG": tag}
    result, calls = run(mode, CARGO_REGISTRY_TOKEN="short-lived", **env)
    assert result.returncode != 0
    assert "::error::" in result.stderr
    assert calls == []


def test_packaging_builds_the_crate_and_uploads_nothing(run: Any) -> None:
    result, calls = run("package", RELEASE_TAG=f"v{_VERSION}")
    assert result.returncode == 0, result.stderr
    assert calls == ["publish --dry-run --locked token="]


def test_publishing_uploads_without_building_again(run: Any) -> None:
    """A build would run other people's build scripts with the token in reach."""
    result, calls = run("publish", RELEASE_TAG=f"v{_VERSION}", CARGO_REGISTRY_TOKEN="short-lived")
    assert result.returncode == 0, result.stderr
    assert calls[-1] == "publish --locked --no-verify token=short-lived"
    assert "short-lived" not in result.stdout + result.stderr


def test_publishing_twice_is_not_a_failure(run: Any) -> None:
    result, calls = run("publish", RELEASE_TAG=f"v{_VERSION}", CARGO_REGISTRY_TOKEN="short-lived", PUBLISHED="yes")
    assert result.returncode == 0, result.stderr
    assert [call.split()[0] for call in calls] == ["info"]
    assert "already" in result.stdout


def test_publishing_without_a_token_fails_out_loud(run: Any) -> None:
    result, calls = run("publish", RELEASE_TAG=f"v{_VERSION}")
    assert result.returncode != 0
    assert "::error::" in result.stderr
    assert calls == []


@pytest.mark.parametrize("args", [(), ("upload",)])
def test_an_unknown_request_does_nothing(run: Any, args: tuple[str, ...]) -> None:
    result, calls = run(*args, RELEASE_TAG=f"v{_VERSION}", CARGO_REGISTRY_TOKEN="short-lived")
    assert result.returncode != 0
    assert calls == []
