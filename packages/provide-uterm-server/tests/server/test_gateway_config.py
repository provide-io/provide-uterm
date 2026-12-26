#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The settings of the SSH gateways, and what a server needs to have any."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any
from unittest import mock

import pytest
from pydantic import ValidationError

from provide.uterm.server.app import create_server_app
from provide.uterm.server.app.gateways import _validate_gateways
from provide.uterm.server.cli import main
from provide.uterm.server.config import config_from_mapping, default_server_config, load_server_config
from provide.uterm.server.config_schema import ServerBindConfig
from provide.uterm.server.config_schema_gateway import GatewayConfig

PACKAGES = Path(__file__).parents[3]
KEYS = json.loads((PACKAGES / "provide-uterm-ts" / "testdata" / "gatewaypass_golden.json").read_text("utf-8"))["keys"]
STARTUP = json.loads((PACKAGES / "provide-uterm-ts" / "testdata" / "gatewaylogin_golden.json").read_text("utf-8"))[
    "startup"
]
PUBLIC = "https://uterm.example.com"


def _office(**changes: Any) -> dict[str, Any]:
    return {"id": "office", "public_key": KEYS["office"]["public_pem"]} | changes


@pytest.mark.parametrize("row", STARTUP, ids=lambda row: row["name"])
def test_a_server_starts_or_says_why_not(row: dict[str, Any]) -> None:
    config = config_from_mapping(row["config"])
    if row["moved"]:
        config.server.assume_public_base_url(config.server.public_base_url)
    if row["error"] is None:
        _validate_gateways(config)
        return
    with pytest.raises(ValueError, match="auth.gateways") as refused:
        _validate_gateways(config)
    assert str(refused.value) == row["error"]
    assert "secret" not in str(refused.value)


def test_the_check_is_part_of_the_start() -> None:
    config = default_server_config()
    config.auth.mode = "dev_token"
    config.auth.gateways = [GatewayConfig(**_office())]
    with pytest.raises(ValueError, match="server.public_base_url written out"):
        create_server_app(config, api_only=True)


@pytest.mark.parametrize(
    ("changes", "message"),
    [
        ({"id": "Office"}, "an id is 1 to 63"),
        ({"public_key": "nonsense"}, "public_key of 'office' is not a public key in PEM"),
    ],
)
def test_a_gateway_that_is_no_use_is_an_error(changes: dict[str, Any], message: str) -> None:
    with pytest.raises(ValueError, match=message):
        config_from_mapping({"auth": {"gateways": [_office(**changes)]}})


def test_a_name_is_quoted_up_to_a_length() -> None:
    with pytest.raises(ValidationError) as refused:
        GatewayConfig(**_office(id="A" * 100))
    assert [error["msg"] for error in refused.value.errors()] == [
        f"Value error, auth.gateways: an id is 1 to 63 of a-z, 0-9 and -, and does not begin with -; got: '{'A' * 80}'"
    ]


def test_a_private_key_in_the_wrong_place_is_not_quoted() -> None:
    pem = KEYS["office"]["private_pem"]
    with pytest.raises(ValueError, match="is not a public key") as refused:
        config_from_mapping({"auth": {"gateways": [_office(public_key=pem)]}})
    assert pem.splitlines()[1][:20] not in str(refused.value)


@pytest.mark.parametrize(
    ("changes", "message"),
    [
        ({"id": "branch"}, "'office' and 'branch' have the same public_key"),
        ({"public_key": KEYS["branch"]["public_pem"]}, "the id 'office' is there twice"),
    ],
)
def test_a_pass_must_say_which_gateway_made_it(changes: dict[str, Any], message: str) -> None:
    with pytest.raises(ValueError, match=message):
        config_from_mapping({"auth": {"gateways": [_office(), _office(**changes)]}})


def test_there_may_be_more_than_one_gateway() -> None:
    branch = {"id": "branch", "public_key": KEYS["branch"]["public_pem"]}
    config = config_from_mapping({"auth": {"gateways": [_office(), branch]}})
    assert [gateway.id for gateway in config.auth.gateways] == ["office", "branch"]


@pytest.mark.parametrize("days", [1, 365])
def test_the_idle_limit_may_be_at_its_limits(days: int) -> None:
    config = config_from_mapping({"auth": {"ssh_key_max_idle_days": days}})
    assert config.auth.ssh_key_max_idle_days == days


@pytest.mark.parametrize("days", [0, -1, 366])
def test_the_idle_limit_has_limits(days: int) -> None:
    with pytest.raises(ValueError, match="must be 1 to 365"):
        config_from_mapping({"auth": {"ssh_key_max_idle_days": days}})
    assert default_server_config().auth.ssh_key_max_idle_days == 30


def test_gateways_are_read_from_toml(tmp_path: Path) -> None:
    path = tmp_path / "server.toml"
    pem = KEYS["office"]["public_pem"]
    path.write_text(
        f'[server]\npublic_base_url = "{PUBLIC}"\n\n[auth]\nssh_key_max_idle_days = 7\n\n'
        f'[[auth.gateways]]\nid = "office"\nallow_admin = true\npublic_key = """\n{pem}"""\n'
    )
    config = load_server_config(path)
    assert config.auth.ssh_key_max_idle_days == 7
    assert [(gateway.id, gateway.allow_admin) for gateway in config.auth.gateways] == [("office", True)]
    assert config.server.names_public_address
    _validate_gateways(config)


def test_an_address_is_written_out_or_made_up() -> None:
    assert not ServerBindConfig().names_public_address
    assert not default_server_config().server.names_public_address
    assert not config_from_mapping({"server": {"port": 9000}}).server.names_public_address
    assert config_from_mapping({"server": {"public_base_url": PUBLIC}}).server.names_public_address
    # A program that builds its own configuration writes it out by assigning it.
    config = default_server_config()
    config.server.public_base_url = PUBLIC
    assert config.server.names_public_address


@pytest.mark.parametrize("argv", [["--port", "9000"], ["--host", "localhost"]])
def test_the_command_line_makes_an_address_up(argv: list[str], tmp_path: Path) -> None:
    path = tmp_path / "server.toml"
    path.write_text(f'[server]\npublic_base_url = "{PUBLIC}"\n')
    with (
        mock.patch("provide.uterm.server.cli.create_server_app") as create,
        mock.patch("uvicorn.run"),
    ):
        main(["--config", str(path), *argv])
    assert not create.call_args.args[0].server.names_public_address
