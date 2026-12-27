#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Memray stress test for WebhookManager dispatch (JSON + HMAC + httpx2 POST)."""

from __future__ import annotations

import asyncio
import importlib.util
import re
import subprocess
from pathlib import Path

import httpx2
import pytest

from provide.uterm.server import _http

from .conftest import assert_allocation_within_threshold

SCRIPT = Path(__file__).resolve().parents[2] / "scripts" / "memray_webhook_stress.py"


@pytest.mark.asyncio
async def test_each_profiled_delivery_reaches_the_mock_transport(monkeypatch: pytest.MonkeyPatch) -> None:
    spec = importlib.util.spec_from_file_location("webhook_profile", SCRIPT)
    assert spec and spec.loader
    profile = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(profile)
    profile.NUM_EVENTS = 2
    profile.NUM_WEBHOOKS = 2
    sent: list[str] = []
    handle = httpx2.MockTransport.handle_async_request

    async def record(_transport: httpx2.MockTransport, request: httpx2.Request) -> httpx2.Response:
        sent.append(request.method)
        return await handle(_transport, request)

    factory = _http.async_client
    monkeypatch.setattr(httpx2.MockTransport, "handle_async_request", record)
    async with asyncio.timeout(3):
        await profile.main()
    assert sent == ["POST"] * 4
    assert _http.async_client is factory


@pytest.mark.memray
@pytest.mark.slow
def test_webhook_stress(memray_output_dir: Path, memray_baseline: dict[str, int]) -> None:
    """Stress test WebhookManager._deliver: 10 webhooks x 5k events with mock transport."""
    output_bin = memray_output_dir / "webhook_stress.bin"

    result = subprocess.run(
        ["python", "-m", "memray", "run", "--force", "-o", str(output_bin), str(SCRIPT)],
        cwd=str(Path(__file__).parent.parent.parent),
        capture_output=True,
        text=True,
        timeout=300,
    )
    assert result.returncode == 0, f"memray run failed: {result.stderr}"

    stats_result = subprocess.run(
        ["python", "-m", "memray", "stats", str(output_bin)],
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert stats_result.returncode == 0, f"memray stats failed: {stats_result.stderr}"

    match = re.search(r"Total allocations:\s+([\d,]+)", stats_result.stdout)
    assert match, f"Could not parse allocations from memray stats:\n{stats_result.stdout}"
    total_allocations = int(match.group(1).replace(",", ""))

    baseline = memray_baseline.get("webhook_total_allocations")
    assert_allocation_within_threshold(baseline, total_allocations, "Webhook")

    if baseline is None:
        memray_baseline["webhook_total_allocations"] = total_allocations
