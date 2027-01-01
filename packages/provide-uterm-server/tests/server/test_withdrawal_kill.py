#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A watch that never looks turns round and round, and no time limit in its own loop can stop it.

So this runs before the other tests of ``withdrawal`` when it is mutated.
"""

from __future__ import annotations

import asyncio
import math
from unittest import mock

from provide.uterm.server.withdrawal import Patience, Visits


async def test_a_change_is_looked_at_before_the_next_is_waited_for() -> None:
    judge = mock.Mock(
        good_for_s=lambda _visit, _since_s=None: math.inf, lost=lambda _visit: False, cut_off=lambda _visit: False
    )
    judge.judge = mock.AsyncMock(return_value=None)
    visits = Visits(judge)
    visit = visits.open("s1", "terminal", {})
    # The second time round it is gone, whether or not it was looked at.
    visit.is_gone = iter([False, True]).__next__
    await visits.settle(visit)
    visits.session_changed("s1")
    async with asyncio.timeout(5):
        while not judge.judge.mock_calls and list(visits):
            await asyncio.sleep(0)
    assert judge.judge.mock_calls == [mock.call(visit)]
    visits.close(visit)


async def test_success_uses_start_of_policy_request_for_expiry() -> None:
    judge = mock.Mock()
    judge.wall_time.return_value = 42.125
    judge.good_for_s.return_value = 0.25
    judge.judge = mock.AsyncMock(return_value=None)
    visits = Visits(judge)
    visit = visits.open("s1", "terminal", {})
    try:
        assert await visits._look(visit, Patience(visits._clock)) == 0.25
        judge.good_for_s.assert_called_once_with(visit, 42.125)
    finally:
        visits.close(visit)
