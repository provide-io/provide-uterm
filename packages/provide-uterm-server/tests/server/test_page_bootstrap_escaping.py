#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Nothing a session is called can end or swallow a page's bootstrap script.

``</script>`` ends the element. ``<!--<script>`` is worse hidden: it puts the
HTML parser in its double-escaped state, where the element's own closing tag no
longer closes it and the rest of the page is read as script text.
"""

from __future__ import annotations

import json
import re

import pytest

from provide.uterm.server.ui import _bootstrap_tag, session_page_html

_TAG = re.compile(r"<script type='application/json' id='app-bootstrap'>(.*?)</script>", re.S)


@pytest.mark.parametrize("name", ["<!--<script>", "</script><script>x</script>", "<b>", "a < b", "plain", "\u2028é"])
def test_a_display_name_stays_inside_the_script(name: str) -> None:
    page = session_page_html(name, "/assets", "s1", operator=False, app_path="/app")
    found = _TAG.search(page)
    assert found is not None
    assert "<" not in found[1]
    assert json.loads(found[1])["title"] == name


def test_the_escape_is_the_json_one() -> None:
    assert _bootstrap_tag({"n": "<!--</"}) == (
        "<script type='application/json' id='app-bootstrap'>" + '{"n": "\\u003c!--\\u003c/"}' + "</script>"
    )
