#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

import yaml

_ROOT = Path(__file__).resolve().parents[2]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))
from scripts.package_metadata import DEPENDENT_PACKAGES, PUBLISHED_PACKAGES

_SCRIPT_PATH = _ROOT / "scripts" / "verify_package_artifacts.py"
_spec = importlib.util.spec_from_file_location("verify_package_artifacts", _SCRIPT_PATH)
assert _spec is not None and _spec.loader is not None
artifacts = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = artifacts
_spec.loader.exec_module(artifacts)


def test_published_packages_cover_workspace_python_distributions() -> None:
    assert [pkg.name for pkg in artifacts.PUBLISHED_PACKAGES] == [
        "provide-uterm",
        "provide-uterm-server",
        "provide-uterm-client",
        "provide-uterm-platform",
        "provide-uterm-cloudflare",
        "provide-uterm-annotation",
    ]


def test_entry_point_expectations_cover_cli_packages() -> None:
    by_name = {pkg.name: pkg.entry_points for pkg in artifacts.PUBLISHED_PACKAGES}
    assert by_name["provide-uterm"] == {}
    assert by_name["provide-uterm-server"] == {"uterm": "provide.uterm.cli:main"}
    assert by_name["provide-uterm-client"] == {"uterm-mcp": "provide.uterm.ai.cli:main"}
    assert by_name["provide-uterm-platform"] == {"uterm-manager": "provide.uterm.manager.cli:main"}
    assert by_name["provide-uterm-cloudflare"] == {"uterm-cf": "provide.uterm.cloudflare.cli:main"}
    # A library layer, not a tool: it ships no console script.
    assert by_name["provide-uterm-annotation"] == {}


def test_required_package_data_includes_py_typed_and_server_frontend() -> None:
    by_name = {pkg.name: artifacts._required_members(pkg) for pkg in artifacts.PUBLISHED_PACKAGES}
    assert "provide/uterm/py.typed" in by_name["provide-uterm"]
    assert "provide/uterm/py.typed" in by_name["provide-uterm-server"]
    assert "provide/uterm/ai/py.typed" in by_name["provide-uterm-client"]
    assert "provide/uterm/pty/py.typed" in by_name["provide-uterm-platform"]
    assert "provide/uterm/cloudflare/py.typed" in by_name["provide-uterm-cloudflare"]
    assert any(member.startswith("provide/uterm/server/frontend/") for member in by_name["provide-uterm-server"])


def test_release_workflow_matrices_match_package_metadata() -> None:
    workflow = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "release.yml"
    parsed = yaml.safe_load(workflow.read_text(encoding="utf-8"))
    jobs = parsed["jobs"]

    published = tuple(package.name for package in PUBLISHED_PACKAGES)
    assert tuple(jobs["build"]["strategy"]["matrix"]["package"]) == published

    for job_name in ("testpypi-dependents", "verify-dependents", "pypi-dependents"):
        assert tuple(jobs[job_name]["strategy"]["matrix"]["package"]) == DEPENDENT_PACKAGES


def test_release_workflow_installed_package_verification_uses_package_metadata() -> None:
    workflow = Path(__file__).resolve().parents[2] / ".github" / "workflows" / "release.yml"
    parsed = yaml.safe_load(workflow.read_text(encoding="utf-8"))
    jobs = parsed["jobs"]

    expected_commands = {
        "verify-terminal": "python scripts/verify_installed_package.py provide-uterm",
        "verify-dependents": 'python scripts/verify_installed_package.py "${{ matrix.package }}"',
        "verify-cloudflare": "python scripts/verify_installed_package.py provide-uterm-cloudflare",
    }
    for job_name, command in expected_commands.items():
        runs = [step.get("run") for step in jobs[job_name]["steps"] if isinstance(step, dict)]
        assert command in runs


def test_release_builds_the_server_ui_before_the_wheel() -> None:
    jobs = yaml.safe_load((_ROOT / ".github/workflows/release.yml").read_text())["jobs"]
    steps = jobs["build"]["steps"]
    node = next(step for step in steps if step.get("uses", "").startswith("actions/setup-node@"))
    assert node["with"]["node-version-file"] == ".nvmrc"
    install = next(step for step in steps if step.get("run") == "npm ci --ignore-scripts")
    frontend = next(step for step in steps if step.get("run") == "npm run build:frontend")
    build = next(step for step in steps if step.get("run", "").startswith("uv build --package"))
    assert steps.index(node) < steps.index(install) < steps.index(frontend) < steps.index(build)
    assert all(step["if"] == "matrix.package == 'provide-uterm-server'" for step in (node, install, frontend))


def test_release_checks_the_downloaded_build_before_publishing_or_signing() -> None:
    jobs = yaml.safe_load((_ROOT / ".github/workflows/release.yml").read_text())["jobs"]
    check = jobs["verify-wheels"]
    assert check["needs"] == ["build", "verify-ports"]
    assert jobs["testpypi-terminal"]["needs"] == "verify-wheels"
    assert jobs["dry-run"]["needs"] == "verify-wheels"
    for job_name in ("nuget-csharp", "go-module-tag", "crate-package"):
        assert jobs[job_name]["needs"] == ["verify-wheels"]
    commands = [step.get("run", "") for step in check["steps"]]
    assert "python scripts/verify_package_artifacts.py --check-only" in commands
    assert "bash ci/smoke_release_wheels.sh" in commands
    assert not any("uv build" in command for command in commands)


def test_clean_checkout_requires_built_frontend_in_each_server_archive(tmp_path, monkeypatch) -> None:
    monkeypatch.setattr(artifacts, "ROOT", tmp_path)
    server = next(pkg for pkg in PUBLISHED_PACKAGES if pkg.name == "provide-uterm-server")
    required = artifacts._required_members(server)
    for name in (
        "terminal.html",
        "hijack.html",
        "panels.html",
        "vnc.html",
        "vite-manifest.json",
        "vanilla-manifest.json",
    ):
        assert f"provide/uterm/server/frontend/{name}" in required


def test_wrong_version_cannot_pass_verification(tmp_path, monkeypatch) -> None:
    import pytest

    (tmp_path / "VERSION").write_text("1.0.1\n")
    monkeypatch.setattr(artifacts, "ROOT", tmp_path)
    metadata = "Name: provide-uterm\nVersion: 1.0.0\n"
    monkeypatch.setattr(artifacts, "_read_wheel_text", lambda *_: metadata)
    with pytest.raises(RuntimeError, match="1.0.1"):
        artifacts._assert_wheel_metadata(Path("core.whl"), PUBLISHED_PACKAGES[0])


def test_every_release_build_includes_isolated_install_checks_before_publication() -> None:
    jobs = yaml.safe_load((_ROOT / ".github/workflows/release.yml").read_text())["jobs"]
    ports = jobs["verify-ports"]
    assert ports["if"] == jobs["build"]["if"]
    assert ports["strategy"]["matrix"]["port"] == ["rust", "go", "csharp", "typescript"]
    assert ports["permissions"] == {"contents": "read"}
    assert any(step.get("run") == 'bash ci/smoke_release_port.sh "${{ matrix.port }}"' for step in ports["steps"])
    assert jobs["verify-wheels"]["needs"] == ["build", "verify-ports"]
