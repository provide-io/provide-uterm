#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""The page where a person registers an SSH key, and the address every gateway gives for it."""

from __future__ import annotations

import json
import re
from typing import Any

import pytest
from fastapi.responses import HTMLResponse, RedirectResponse
from fastapi.routing import APIRoute

from provide.uterm.server.gateway_pass import KEYS_PAGE
from provide.uterm.server.routes.ssh_keys import create_ssh_keys_page_router

from .gateway_helpers import Server, person

ALICE = person("alice")


def _bootstrap(html: str) -> dict[str, Any]:
    found = re.search(r"<script type='application/json' id='app-bootstrap'>(.*?)</script>", html)
    assert found is not None
    told: dict[str, Any] = json.loads(found[1])
    return told


def test_the_router_declares_the_page_and_redirect_response_types() -> None:
    router = create_ssh_keys_page_router("/console")
    assert {route.path: route.response_class for route in router.routes if isinstance(route, APIRoute)} == {
        "/console/ssh-keys": HTMLResponse,
        KEYS_PAGE: RedirectResponse,
    }


def test_the_page_is_among_the_others() -> None:
    with Server(server={"host": "127.0.0.1", "public_base_url": "https://uterm.example.com", "title": "Lab"}) as server:
        answer = server.client.get("/app/ssh-keys", headers=ALICE)
    assert answer.status_code == 200
    assert answer.headers["content-type"] == "text/html; charset=utf-8"
    assert _bootstrap(answer.text) == {
        "page_kind": "ssh-keys",
        "title": "Lab",
        "app_path": "/app",
        "assets_path": "/_terminal",
    }
    assert "<title>Lab</title>" in answer.text


def test_the_dashboard_leads_to_the_page_if_there_is_a_gateway() -> None:
    told = {"page_kind": "dashboard", "title": "provide-uterm-server", "app_path": "/app", "assets_path": "/_terminal"}
    with Server() as server:
        assert _bootstrap(server.client.get("/app/", headers=ALICE).text) == told | {"ssh_keys": True}
    with Server(auth={"gateways": []}) as server:
        assert _bootstrap(server.client.get("/app/", headers=ALICE).text) == told


def test_the_page_loads_nothing_from_another_host() -> None:
    ui = {"xterm_cdn": "https://cdn.example/xterm", "fonts_cdn": "https://cdn.example/font.css"}
    with Server(ui=ui) as server:
        assert "cdn.example" in server.client.get("/app/", headers=ALICE).text
        assert "//" not in server.client.get("/app/ssh-keys", headers=ALICE).text


@pytest.mark.parametrize("scheme", ["http", "https"])
def test_the_page_remembers_who_opened_it(scheme: str) -> None:
    with Server() as server:
        answer = server.client.get("/app/ssh-keys", headers=ALICE | {"x-forwarded-proto": scheme})
    secure = "; Secure" if scheme == "https" else ""
    assert answer.headers.get_list("set-cookie") == [
        f"uterm_principal=alice; HttpOnly; Path=/; SameSite=lax{secure}",
        f"uterm_surface=operator; HttpOnly; Path=/; SameSite=lax{secure}",
    ]


@pytest.mark.parametrize(
    ("app_path", "page", "location"),
    [("/ui/", "/ui/ssh-keys", "../ui/ssh-keys"), ("/", "/ssh-keys", "../ssh-keys")],
)
def test_the_address_a_gateway_gives_leads_to_the_page(app_path: str, page: str, location: str) -> None:
    with Server(ui={"app_path": app_path}) as server:
        moved = server.client.get(KEYS_PAGE, headers=ALICE, follow_redirects=False)
        assert (moved.status_code, moved.headers["location"]) == (307, location)
        there = server.client.get(KEYS_PAGE, headers=ALICE)
    assert there.url.path == page
    assert _bootstrap(there.text)["app_path"] == app_path.rstrip("/")


def test_nobody_sees_the_page_without_signing_in() -> None:
    with Server(ui={"app_path": "/ui"}) as server:
        answers = [server.client.get(path, follow_redirects=False).status_code for path in (KEYS_PAGE, "/ui/ssh-keys")]
    assert answers == [401, 401]


def test_a_server_without_gateways_has_no_such_page() -> None:
    with Server(auth={"gateways": []}) as server:
        assert server.client.get(KEYS_PAGE, headers=ALICE).status_code == 404
