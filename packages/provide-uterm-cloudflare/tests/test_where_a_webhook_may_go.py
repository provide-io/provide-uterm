#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""What may be registered as a webhook, and what is looked at again when it is used.

A webhook leads out of the network and never into one, however the address is
spelt. One that an earlier version let through does not get anything either.
"""

from __future__ import annotations

from typing import Any

import pytest
from cf_session_doubles import Edge, signed_in
from provide.uterm.cloudflare.do import _webhooks

OUTSIDE = [
    "https://hooks.example.test/path?key=1",
    "https://hooks.example.test:8443/",
    "https://hooks.example.test./",
    "https://8.8.8.8/",
    "https://[2606:4700:4700::1111]/",
]
INSIDE = [
    # The spellings of IPv4 that a browser, and so fetch, understands.
    "https://2130706433/",
    "https://0x7f000001/",
    "https://0177.0.0.1/",
    "https://127.1/",
    "https://127.0.0.1./",
    "https://１２７.0.0.1/",  # noqa: RUF001
    "https://127%2e0.0.1/",
    # An IPv4 address inside of an IPv6 one.
    "https://[::ffff:10.0.0.1]/",
    "https://[::ffff:a9fe:a9fe]/",
    "https://[2002:7f00:1::]/",
    "https://[64:ff9b::a00:1]/",
    "https://[::127.0.0.1]/",
    # Ranges that the list of prefixes left out.
    "https://172.16.0.1/",
    "https://100.65.0.1/",
    "https://198.18.0.1/",
    "https://224.0.0.1/",
    "https://240.0.0.1/",
    "https://[::]/",
    "https://[fe90::1]/",
    "https://[ff02::1]/",
    "https://[fd00:ec2::254]/",
    # What it had.
    "https://127.0.0.1/",
    "https://10.0.0.1/",
    "https://169.254.169.254/",
    "https://[::1]/",
    # Names that mean this machine, or one of the network that asks.
    "https://localhost/",
    "https://localhost./",
    "https://anything.localhost/",
    "https://metadata.google.internal/",
    "https://metadata.google.internal./",
    "https://metadata/",
    "https://intranet/",
    # Python and fetch do not agree on where this one leads.
    "https://127.0.0.1\\@hooks.example.test/",
    "https://hooks.example.test\\@127.0.0.1/",
]


@pytest.fixture
def posts(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """The URLs that something was posted to."""
    sent: list[str] = []

    async def fetch(url: str, **_options: Any) -> None:
        sent.append(url)

    monkeypatch.setattr(_webhooks, "_outbound_fetch", fetch)
    return sent


async def _register(edge: Edge, **fields: Any) -> tuple[int, Any]:
    body = {"url": OUTSIDE[0], **fields}
    return await edge.ask("/api/sessions/s1/webhooks", method="POST", body=body, headers=signed_in())


@pytest.mark.parametrize(
    ("error", "event"), [(TimeoutError, "webhook_delivery_timeout"), (OSError, "webhook_delivery_error")]
)
async def test_delivery_failure_keeps_destinations_private(
    error: type[Exception], event: str, caplog: pytest.LogCaptureFixture
) -> None:
    async def fail(url: str, **_kwargs: Any) -> None:
        raise error(url)

    await _webhooks._deliver_webhook(OUTSIDE[0], {}, None, _fetch=fail)
    assert event in caplog.text
    assert "hooks.example.test" not in caplog.text


@pytest.mark.parametrize("url", OUTSIDE)
async def test_it_leads_outside(url: str, posts: list[str]) -> None:
    edge = Edge()
    assert (await _register(edge, url=url))[0] == 200
    await _webhooks.fire_webhooks(edge.runtime, {"type": "term"})
    assert posts == [url]


@pytest.mark.parametrize("url", INSIDE)
async def test_it_does_not_lead_inside(url: str) -> None:
    assert await _register(Edge(), url=url) == (422, {"error": "url host is not allowed"})


@pytest.mark.parametrize("url", INSIDE)
async def test_one_that_was_registered_before_gets_nothing(
    url: str, posts: list[str], caplog: pytest.LogCaptureFixture
) -> None:
    edge = Edge()
    edge.runtime.store.save_webhook("w1", "s1", url)
    edge.runtime.store.save_webhook("w2", "s1", OUTSIDE[0])
    await _webhooks.fire_webhooks(edge.runtime, {"type": "term"})
    assert posts == [OUTSIDE[0]]
    assert "webhook_not_allowed" in caplog.text
    assert "url=" not in caplog.text


@pytest.mark.parametrize(
    ("url", "error"),
    [
        ("http://hooks.example.test/", "url must use https"),
        ("https:///path", "url host is required"),
        ("https:127.0.0.1/", "url host is required"),
        ("https:\\\\127.0.0.1/", "url host is required"),
        ("https://[nonsense/", "url is not a valid URL"),
        ("", "url is required"),
        (7, "url is required"),
    ],
)
async def test_what_is_no_url_of_a_webhook(url: object, error: str) -> None:
    assert await _register(Edge(), url=url) == (422, {"error": error})


@pytest.mark.parametrize("types", ["term", [1], ["term", None], [["term"]], {"term": 1}])
async def test_the_types_are_a_list_of_strings(types: object) -> None:
    refused = (422, {"error": "event_types must be a list of strings"})
    assert await _register(Edge(), event_types=types) == refused


@pytest.mark.parametrize("secret", [7, ["key"], {"key": 1}, True])
async def test_the_secret_is_a_string(secret: object) -> None:
    assert await _register(Edge(), secret=secret) == (422, {"error": "secret must be a string"})


async def test_what_is_left_out_may_be_null() -> None:
    edge = Edge()
    assert (await _register(edge, event_types=None, pattern=None, secret=None))[0] == 200
    (stored,) = edge.runtime.store.load_webhooks("s1")
    assert (stored["event_types"], stored["pattern"], stored["secret"]) == (None, None, None)
