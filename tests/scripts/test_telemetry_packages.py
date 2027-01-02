#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Every distribution declares the telemetry SDK it imports, including the fuzz build."""

from __future__ import annotations

import ast
import json
import tomllib
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
PACKAGES = ROOT / "packages"
RUST = PACKAGES / "provide-uterm-rust"
VERSION = "0.13.0"
PYTHON_VERSION = "0.13.1"


def locked(path: Path) -> list[str]:
    packages = tomllib.loads(path.read_text())["package"]
    return [pkg["version"] for pkg in packages if pkg["name"] == "provide-telemetry"]


@pytest.mark.parametrize("lock", [RUST / "Cargo.lock", RUST / "fuzz/Cargo.lock", ROOT / "uv.lock"])
def test_telemetry_release(lock: Path) -> None:
    assert locked(lock) == [PYTHON_VERSION if lock.name == "uv.lock" else VERSION]


@pytest.mark.parametrize("manifest", [ROOT / "pyproject.toml", *sorted(PACKAGES.glob("*/pyproject.toml"))])
def test_python_distributions_declare_telemetry(manifest: Path) -> None:
    dependencies = tomllib.loads(manifest.read_text())["project"]["dependencies"]
    assert f"provide-telemetry>={PYTHON_VERSION}" in dependencies


def test_application_logs_use_the_sdk() -> None:
    # The framework loggers only install filters for third-party diagnostics.
    framework_filters = {"server/_http.py", "server/ws_denial.py", "uterm/_http_logging.py"}
    bypasses = []
    for source in sorted(PACKAGES.glob("*/src/provide/uterm/**/*.py")):
        code = source.read_text()
        if "logging" not in code and "structlog" not in code:
            continue
        if "/".join(source.parts[-2:]) in framework_filters:
            continue
        for node in ast.walk(ast.parse(code)):
            if isinstance(node, ast.Import):
                modules = [alias.name for alias in node.names]
            elif isinstance(node, ast.ImportFrom):
                modules = [node.module or ""]
            else:
                continue
            if any(name.split(".")[0] in {"logging", "structlog"} for name in modules):
                bypasses.append(source.relative_to(ROOT).as_posix())
    assert not bypasses


def test_all_javascript_distributions_resolve_the_same_sdk() -> None:
    packages = json.loads((ROOT / "package-lock.json").read_text())["packages"]
    name = "@provide-io/telemetry"
    installed = [entry["version"] for path, entry in packages.items() if path.endswith(f"node_modules/{name}")]
    assert installed == [VERSION]
    for suffix in ("ts", "frontend", "app"):
        directory = f"packages/provide-uterm-{suffix}"
        metadata = json.loads((ROOT / directory / "package.json").read_text())
        assert metadata["dependencies"][name] == VERSION
        assert packages[directory]["dependencies"][name] == VERSION


def test_browser_consumer_locks_the_workspace_sdk() -> None:
    """A consumer installed outside the workspace cannot rely on hoisted modules."""
    fixture = ROOT / "tests/fixtures/browser-consumer/package-lock.json"
    resolved = json.loads(fixture.read_text())["packages"]
    sdk = "node_modules/@provide-io/telemetry"
    assert [pkg["version"] for path, pkg in resolved.items() if path.endswith(sdk)] == [VERSION]


@pytest.mark.parametrize("suffix", ["app", "frontend", "ts"])
def test_browser_consumer_tracks_local_manifests(suffix: str) -> None:
    name = f"provide-uterm-{suffix}"
    fixture = ROOT / "tests/fixtures/browser-consumer/package-lock.json"
    installed = json.loads(fixture.read_text())["packages"][f"node_modules/{name}"]
    manifest = json.loads((PACKAGES / name / "package.json").read_text())
    for field in ("version", "dependencies", "optionalDependencies", "peerDependencies"):
        assert installed.get(field) == manifest.get(field), field
    expected_bins = {key: path.removeprefix("./") for key, path in manifest.get("bin", {}).items()}
    assert installed.get("bin", {}) == expected_bins


def test_go_and_dotnet_declare_the_same_sdk() -> None:
    go = PACKAGES / "provide-uterm-go"
    module = f"github.com/provide-io/provide-telemetry/go v{VERSION}"
    assert any(row.strip() == module for row in (go / "go.mod").read_text().splitlines())
    assert any(row.startswith(f"{module} h1:") for row in (go / "go.sum").read_text().splitlines())
    props = (PACKAGES / "provide-uterm-csharp/Directory.Build.props").read_text()
    assert f'<PackageReference Include="Provide.Telemetry" Version="{VERSION}"' in props


def test_tunnel_diagnostics_only_use_public_event_fields() -> None:
    """Only fixed categories belong in application logs. Audit records have their own policy."""
    source = PACKAGES / "provide-uterm-server/src/provide/uterm/server/app/factory_tunnel_auth.py"
    contract = json.loads((ROOT / "spec/tunnel_diagnostics.json").read_text(encoding="utf-8"))
    worker_fields = contract.pop("worker_replaced_before_registration")
    assert worker_fields == {}
    assert len(contract) == 3 and all(fields == {} for fields in contract.values())
    expected = {**contract, "tunnel_worker_token_validated": {}, "tunnel_worker_token_validation_failed": {}}
    seen = set()
    for node in ast.walk(ast.parse(source.read_text(encoding="utf-8"))):
        if not isinstance(node, ast.Call) or not isinstance(node.func, ast.Attribute):
            continue
        if not isinstance(node.func.value, ast.Name) or node.func.value.id != "logger":
            continue
        assert len(node.args) == 1 and isinstance(node.args[0], ast.Constant)
        event = node.args[0].value
        fields = {item.arg: ast.literal_eval(item.value) for item in node.keywords}
        if event == "tunnel_token_validated":
            assert fields in ({"access_kind": "share"}, {"access_kind": "control"})
        else:
            assert fields == expected[event]
        seen.add(event)
    assert seen == {*expected, "tunnel_token_validated"}
