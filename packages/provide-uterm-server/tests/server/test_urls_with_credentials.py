#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A setting that is a URL may hold a password, which no log or error repeats."""

from __future__ import annotations

import logging
import traceback
from pathlib import Path

import pytest

from provide.uterm.control.plane.sqlite.connection import SqliteConnectionError
from provide.uterm.server.app import create_server_app
from provide.uterm.server.config import default_server_config

PASSWORD = "hunter2"  # pragma: allowlist secret


@pytest.fixture(autouse=True)
def _every_log_record(caplog: pytest.LogCaptureFixture) -> None:
    caplog.set_level(logging.DEBUG)
    caplog.set_level(logging.DEBUG, logger="httpx2")


def _everything_said_by(exc: BaseException | None) -> str:
    """The traceback, and each error under it even where the chain is hidden."""
    said = "".join(traceback.format_exception(exc))
    while exc is not None:
        said += f"{exc!r} {exc}"
        exc = exc.__cause__ or exc.__context__
    return said


@pytest.mark.parametrize("scheme", ["postgres", "sqlite"])
def test_a_refused_database_url_is_repeated_nowhere(scheme: str, caplog: pytest.LogCaptureFixture) -> None:
    config = default_server_config()
    config.control_plane.backend = "sqlite"
    config.control_plane.database_url = f"{scheme}://user:{PASSWORD}@host/db"
    with pytest.raises(SqliteConnectionError) as refused:
        create_server_app(config, api_only=True)
    assert PASSWORD not in _everything_said_by(refused.value) + caplog.text


def test_startup_names_the_file_the_database_is_in(tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
    config = default_server_config()
    config.control_plane.backend = "sqlite"
    config.control_plane.database_url = f"sqlite://{tmp_path}/control%20plane.db?key={PASSWORD}"
    create_server_app(config, api_only=True)
    assert f"persisted to {tmp_path}/control plane.db. " in caplog.text
    assert PASSWORD not in caplog.text
