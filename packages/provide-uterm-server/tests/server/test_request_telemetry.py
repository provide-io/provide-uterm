#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Request-scoped SDK context, sampling flags and access-log privacy."""

from __future__ import annotations

import json
import logging
import os
import subprocess
import sys
from pathlib import Path
from typing import TypedDict

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient

from provide.telemetry.logger.context import get_context
from provide.uterm.server import default_server_config
from provide.uterm.server.app.middleware import install_cors_security_telemetry, install_request_logging_middleware
from provide.uterm.server.tracing import inject_trace_context


class TraceCase(TypedDict):
    headers: list[str]
    accepted: bool


CASES = json.loads((Path(__file__).resolve().parents[4] / "spec/telemetry_trace.json").read_text())
MARK = "private-marker"


@pytest.fixture
def client() -> TestClient:
    app = FastAPI()
    install_request_logging_middleware(app, inc_metric=lambda *_: None)
    install_cors_security_telemetry(app, config=default_server_config())

    @app.get("/probe/{item}")
    async def probe() -> dict[str, str]:
        headers: dict[str, str] = {}
        inject_trace_context(headers)
        return {"context": str(get_context()), **headers}

    @app.get("/failure/{item}")
    async def fail() -> None:
        raise RuntimeError(MARK)

    return TestClient(app, raise_server_exceptions=False)


@pytest.mark.parametrize("case", CASES)
def test_trace_headers(client: TestClient, case: TraceCase) -> None:
    assert len(CASES) == 25
    values = case["headers"]
    result = client.get("/probe/x", headers=[("traceparent", value) for value in values])
    assert result.status_code == 200
    assert result.json().get("traceparent") == (values[0] if case["accepted"] else None)
    assert "traceparent" not in client.get("/probe/next").json()


@pytest.mark.parametrize(("route", "status"), [("probe", 200), ("failure", 500), ("unknown", 404)])
def test_access_log_uses_only_route_templates(
    client: TestClient, caplog: pytest.LogCaptureFixture, route: str, status: int
) -> None:
    headers = {"x-request-id": MARK, "x-session-id": MARK, "tracestate": f"item={MARK}", "baggage": f"item={MARK}"}
    with caplog.at_level(logging.INFO, logger="provide.uterm.server.app.middleware"):
        result = client.get(f"/{route}/{MARK}?item={MARK}", headers=headers)
    assert result.status_code == status
    if status == 200:
        assert result.headers["x-request-id"] == MARK
        assert MARK not in result.json()["context"]
    messages = [row.getMessage() for row in caplog.records if row.name == "provide.uterm.server.app.middleware"]
    assert messages
    assert MARK not in str(messages)
    assert ("unmatched" if status == 404 else f"/{route}/{{item}}") in str(messages)


@pytest.mark.parametrize(
    ("consent", "rate", "admitted"),
    [("full", "1", True), ("none", "1", False), ("full", "0", False)],
)
def test_sdk_policy_and_stderr(tmp_path: Path, consent: str, rate: str, admitted: bool) -> None:
    # Exercise the published SDK in a new interpreter, before any test logger
    # or pytest plugin has configured the process.
    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "from provide.uterm.server.app.middleware import logger\nlogger.info('uterm_sdk_policy_probe')",
        ],
        env={
            "HOME": str(tmp_path),
            "XDG_CACHE_HOME": str(tmp_path),
            "XDG_CONFIG_HOME": str(tmp_path),
            "UTERM_DEV_TOKEN_PATH": str(tmp_path / "token"),
            "PATH": os.defpath,
            "PYTHONPATH": os.pathsep.join(sys.path),
            "PROVIDE_CONSENT_LEVEL": consent,
            "PROVIDE_SAMPLING_LOGS_RATE": rate,
            "PROVIDE_LOG_LEVEL": "INFO",
        },
        cwd=tmp_path,
        text=True,
        capture_output=True,
        timeout=30,
        check=True,
    )
    assert result.stdout == ""
    assert ("uterm_sdk_policy_probe" in result.stderr) is admitted
