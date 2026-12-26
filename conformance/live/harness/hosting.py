#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""A session of every connector type, on every server.

The scenarios compare what servers answer to requests. A server can answer all
of them well and have nothing behind a session: it says ``running``, and no
connection was ever made. So here a session is used as a person uses it. It is
created by REST, a browser socket is opened, and what counts is what that
browser is shown: what the other side says, the answer to what is typed, and the
last words before the other side ends.

The harness is the browser. The servers are what differs; five clients would
only say the same thing five times.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import re
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

import httpx2
import jsonschema
import websockets
from harness import drivers
from harness.drivers import DriverError, DriverSpec
from harness.expectations import Expectation, check_all
from harness.matrix import ERROR, FAIL, PASS, UNSUPPORTED, Cell
from harness.otherside import ANSWER, GOODBYE, GREETING, LAST_WORDS, LETTERS, LOGGED_IN, OTHER_SIDES, QUESTION
from harness.scenario import schema

from provide.uterm.control_channel import ControlChunk, ControlFrameDecoder, encode_control_frame

if TYPE_CHECKING:
    from collections.abc import AsyncIterator, Callable, Iterable, Mapping, Sequence

#: The contract: what a server shows of a session of each type.
CONTRACT: Final = Path(__file__).resolve().parent.parent / "hosting.json"
#: Who the cells say was the client.
BROWSER: Final = "browser"
#: How long a server has to announce itself.
SERVER_TIMEOUT_S: Final = 60.0
#: How long a browser waits for what it ought to be shown.
PATIENCE_S: Final = 10.0
#: How long a session whose other side has gone is watched for what it does by itself.
GOES_ON_S: Final = 1.0
#: How long the other side says nothing: ten times what a connector waits for one read.
QUIET_S: Final = 1.0
_ID_PREFIX: Final = "hosting_"
_LOOKS_AGAIN_S: Final = 0.05
_KEPT_OF_THE_SCREEN: Final = 300
#: What a recording is asked for at once, which is the most there is.
_ENTRIES: Final = 500
_ESCAPES: Final = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
#: The frame that tells a browser that there is nothing behind the session.
_GONE: Final = "worker_disconnected"
_ENDED: Final = "the session's program or peer ended"

Steps = dict[str, dict[str, Any]]


@dataclass(frozen=True)
class Hosting:
    """What a server shows of a session of one connector type."""

    connector_type: str
    greets_with: str
    answers_with: str
    #: The state of the session once its other side has ended, or ``None`` where none could end.
    ends: str | None
    not_hosted: Mapping[str, str]
    #: What the session's error says when its other side is not to be trusted, or ``None`` where it is.
    refuses: str | None = None
    #: What the contract calls it, where that is not the type.
    name: str | None = None
    #: The bytes that the other side is sent for the letters that a browser types, in hexadecimal.
    hears: str = LETTERS.encode().hex()
    #: What is shown of the letters that the other side writes in UTF-8.
    shows: str = LETTERS
    #: How a session without an other side repeats what was typed, with a group for it.
    repeats: str | None = None

    @property
    def id(self) -> str:
        return _ID_PREFIX + (self.name or self.connector_type)

    @property
    def letters(self) -> dict[str, str]:
        """Where the letters are in what a session shows."""
        if self.repeats is not None:
            return {"whole": self.repeats}
        return {part: f"{part}<([^<>]*)>" for part in ("heard", "whole", "split")}

    @property
    def expectations(self) -> tuple[Expectation, ...]:
        """What holds of every step, whichever server it is."""
        created = ("created", "status", 200, "the type is hosted, or named in hosting.json with the reason")
        if self.refuses is not None:
            return _expected(
                created,
                ("refused", "why", True, "whoever looks at the session is told what is wrong with its other side"),
                ("refused", "connected", False, "there is no session with an other side that is not trusted"),
                ("refused", "logged_in", False, "it is told neither the name nor the password"),
                ("deleted", "status", 200, "a session can be deleted, whatever became of it"),
                ("gone", "status", 404, "a deleted session is not there"),
            )
        steps = [
            created,
            ("greeted", "seen", True, "whoever opens the session sees what its other side said"),
            ("quiet", "lifecycle_state", "running", "an other side that has nothing to say has not gone"),
            ("quiet", "connected", True, "as its state says"),
            ("quiet", "told", False, "no browser is told that it has"),
            ("answered", "seen", True, "what is typed reaches the other side, and its answer the browser"),
            ("late", "seen", True, "whoever comes later and asks for the screen sees what the others see"),
        ]
        as_it_is = {"heard": self.hears, "whole": self.shows, "split": self.shows}
        steps += [
            (place, part, as_it_is[part], why)
            for place, why in (
                ("letters", "the browser is shown each letter as it was printed, also one that came in two pieces"),
                ("letters_late", "so is whoever comes later, on the screen"),
                ("letters_recorded", "and the recording has them so"),
            )
            for part in self.letters
        ]
        steps.append(("letters_recorded", "typed", True, "with what was typed"))
        if self.ends is not None:
            steps += [
                ("ended", "seen", True, "the last words are shown before the session is over"),
                ("ended", "lifecycle_state", self.ends, "a session is over with its other side, unless it waits anew"),
                ("ended", "connected", self.ends == "running", "as its state says"),
                ("ended", "last_error", _ENDED if self.ends == "stopped" else None, "why the session is over"),
                ("again", "started", 200, "a session whose other side had gone can be started again"),
                ("again", "greeted", True, "the browser that stayed sees the other side come back"),
                ("again", "answered", True, "and types to it as before"),
            ]
        steps += [
            ("deleted", "status", 200, "a session can be deleted, whatever became of it"),
            ("deleted", "told", True, "the browser is told that there is nothing behind the session any more"),
            ("gone", "status", 404, "a deleted session is not there"),
        ]
        return _expected(*steps)


def _expected(*rows: tuple[str, str, Any, str]) -> tuple[Expectation, ...]:
    return tuple(Expectation(step, path, "equals", expected, why) for step, path, expected, why in rows)


def load_contract(path: Path = CONTRACT) -> tuple[Hosting, ...]:
    """Read and validate the contract, which names every connector type."""
    raw = json.loads(path.read_text())
    try:
        jsonschema.validate(raw, schema("hosting"))
    except jsonschema.ValidationError as error:
        raise ValueError(f"{path.name} does not match the hosting schema: {error.message}") from error
    return tuple(
        Hosting(
            connector_type=entry.get("connector_type", name),
            greets_with=entry.get("greets_with", re.escape(GREETING)),
            answers_with=entry.get("answers_with", re.escape(ANSWER)),
            ends=entry.get("ends"),
            not_hosted=entry.get("not_hosted", {}),
            refuses=entry.get("refuses"),
            name=name,
            **{key: entry[key] for key in ("hears", "shows", "repeats") if key in entry},
        )
        for name, entry in raw.items()
    )


def run_hosting(
    contract: Iterable[Hosting],
    servers: Sequence[DriverSpec],
    *,
    start_server: Callable[..., Any] = drivers.start_server,
) -> tuple[Cell, ...]:
    """Host a session of every type of *contract* on every server."""
    wanted = tuple(contract)
    cells = [cell for server in servers for cell in _row(wanted, server, start_server)] if wanted else []
    # As the report shows them: one type after the other.
    return tuple(sorted(cells, key=lambda cell: [hosting.id for hosting in wanted].index(cell.scenario_id)))


def _row(contract: Sequence[Hosting], server: DriverSpec, start_server: Callable[..., Any]) -> list[Cell]:
    """One server, every type."""
    cells: list[Cell] = []
    try:
        with start_server(server, auth="dev_token", timeout_s=SERVER_TIMEOUT_S) as running:
            for hosting in contract:
                cells.append(_cell(hosting, server.language, running))
    except DriverError as error:
        cells += [
            Cell(hosting.id, server.language, BROWSER, ERROR, detail=str(error)) for hosting in contract[len(cells) :]
        ]
    return cells


def _cell(hosting: Hosting, server: str, running: Any) -> Cell:
    """One type on one running server."""
    try:
        steps, screen = asyncio.run(_use(hosting, running.base_url, running.token))
    except (OSError, httpx2.HTTPError, websockets.WebSocketException) as error:
        return Cell(hosting.id, server, BROWSER, ERROR, detail=f"{type(error).__name__}: {error}")
    return judge(hosting, server, steps, screen)


def judge(hosting: Hosting, server: str, steps: Steps, screen: str) -> Cell:
    """What *steps* say of the server, of which the browser last saw *screen*."""
    reason = hosting.not_hosted.get(server)
    if reason is not None:
        if _refused(steps):
            return Cell(hosting.id, server, BROWSER, UNSUPPORTED, detail=reason)
        return Cell(
            hosting.id,
            server,
            BROWSER,
            FAIL,
            detail=f"hosting.json says that this type is not hosted ({reason}), and the server did not refuse it",
        )
    # The use of a session ends with the first thing that is not shown, and that
    # is what went wrong. Where nothing did, a step that was not reached is.
    reached = [one for one in hosting.expectations if one.step in steps]
    failures = check_all(reached, steps) or check_all(hosting.expectations, steps)
    if not failures:
        return Cell(hosting.id, server, BROWSER, PASS)
    detail = f"the server said {steps.get('refused', steps['created'])}, and the browser last saw {screen!r}"
    return Cell(hosting.id, server, BROWSER, FAIL, failures=failures, detail=detail)


def _refused(steps: Steps) -> bool:
    """Whether the server itself says that it has no such session."""
    created = steps["created"]
    return created["status"] >= 400 or (created["lifecycle_state"] == "stopped" and bool(created["last_error"]))


@dataclass
class _Browser:
    """One browser socket, and all that it was shown."""

    socket: websockets.ClientConnection
    output: str = ""
    screens: list[str] = field(default_factory=list)
    kinds: set[str] = field(default_factory=set)

    async def listen(self) -> None:
        decoder = ControlFrameDecoder()
        async for message in self.socket:
            for chunk in decoder.feed(message if isinstance(message, str) else message.decode()):
                if not isinstance(chunk, ControlChunk):
                    self.output += chunk.data
                    continue
                self.kinds.add(str(chunk.control.get("type")))
                if "screen" in chunk.control:
                    self.screens.append(str(chunk.control["screen"]))

    async def sees(self, wanted: str) -> bool:
        """Whether *wanted* is shown, now or soon."""
        found = re.compile(wanted)
        return await _soon(lambda: any(found.search(_plain(text)) for text in (self.output, *self.screens)))

    async def reads(self, parts: Mapping[str, str], *, on_screen: bool = False) -> dict[str, str | None]:
        """What is shown for each of *parts*, once all are there.

        A session that has no output, as one of a program has none, shows screens only.
        """
        return await _all_of(parts, lambda: self._screen if on_screen else _plain(self.output) or self._screen)

    @property
    def _screen(self) -> str:
        return _plain(self.screens[-1]) if self.screens else ""

    async def is_told(self, kind: str) -> bool:
        return await _soon(lambda: kind in self.kinds)

    def forget(self) -> None:
        """Have only what is shown from now on count."""
        self.output = ""
        self.screens.clear()

    @property
    def last_seen(self) -> str:
        lines = _plain(self.output or (self.screens[-1] if self.screens else "")).split("\n")
        return "\n".join(line.strip() for line in lines if line.strip())[-_KEPT_OF_THE_SCREEN:]


def _plain(text: str) -> str:
    return _ESCAPES.sub("", text)


def _parts(parts: Mapping[str, str], text: str) -> dict[str, str | None]:
    found = {part: re.findall(wanted, text) for part, wanted in parts.items()}
    return {part: some[-1] if some else None for part, some in found.items()}


async def _all_of(parts: Mapping[str, str], text: Callable[[], str]) -> dict[str, str | None]:
    """The last of each of *parts* in *text*, which grows: when all are in it, or patience is over."""
    await _soon(lambda: None not in _parts(parts, text()).values())
    return _parts(parts, text())


async def _soon(holds: Callable[[], bool]) -> bool:
    deadline = asyncio.get_running_loop().time() + PATIENCE_S
    while not holds():
        if asyncio.get_running_loop().time() > deadline:
            return False
        await asyncio.sleep(_LOOKS_AGAIN_S)
    return True


class _Session:
    """One session, by REST and through browser sockets."""

    def __init__(self, hosting: Hosting, http: httpx2.AsyncClient, headers: Mapping[str, str]) -> None:
        self._hosting = hosting
        self._http = http
        self._headers = headers
        self._id = f"live-{hosting.connector_type.replace('_', '-')}"
        self._path = f"/api/sessions/{self._id}"
        # The recording of an earlier session of this name may still be there.
        self._began = time.time()
        self.steps: Steps = {}

    async def create(self, connector_config: Mapping[str, Any]) -> bool:
        """Create it. Whether there is a session, however it stands."""
        made = await self._http.post(
            "/api/sessions",
            json={
                "session_id": self._id,
                "connector_type": self._hosting.connector_type,
                "connector_config": connector_config,
                "input_mode": "open",
                "auto_start": True,
                "recording_enabled": True,
            },
        )
        self.steps["created"] = {"status": made.status_code, **_standing(made)}
        return made.is_success

    @contextlib.asynccontextmanager
    async def opened(self) -> AsyncIterator[_Browser]:
        """A browser in the session, which hears all that it is shown."""
        base = str(self._http.base_url).replace("http", "ws", 1).rstrip("/")
        url = f"{base}/ws/browser/{self._id}/term"
        async with websockets.connect(url, additional_headers=self._headers) as socket:
            browser = _Browser(socket)
            listening = asyncio.create_task(browser.listen())
            try:
                yield browser
            finally:
                listening.cancel()
                await asyncio.gather(listening, return_exceptions=True)

    async def use(self, browser: _Browser) -> None:
        """Type, and look. No further than to the first thing that is not shown."""
        if not await self._shows("greeted", browser, self._hosting.greets_with):
            return
        await asyncio.sleep(QUIET_S)
        standing = _standing(await self._http.get(self._path))
        self.steps["quiet"] = {**standing, "told": _GONE in browser.kinds}
        await browser.socket.send(f"{QUESTION}\r")
        if not await self._shows("answered", browser, self._hosting.answers_with):
            return
        await browser.socket.send(f"{LETTERS}\r")
        parts = self._hosting.letters
        self.steps["letters"] = await browser.reads(parts)
        async with self.opened() as late:
            # As every page does when it opens.
            await late.socket.send(encode_control_frame({"type": "snapshot_req"}))
            await self._shows("late", late, self._hosting.answers_with)
            self.steps["letters_late"] = await late.reads(parts, on_screen=True)
        self.steps["letters_recorded"] = await self._recorded(parts)
        if self._hosting.ends is not None:
            await browser.socket.send(f"{GOODBYE}\r")
            if await self._shows("ended", browser, re.escape(LAST_WORDS)):
                browser.forget()
                self.steps["ended"] |= await self._after_the_end(self._hosting.ends)
                self.steps["again"] = await self._comes_back(browser)

    async def _recorded(self, parts: Mapping[str, str]) -> dict[str, Any]:
        """What this session's recording has of *parts*, and whether it has what was typed."""
        loop = asyncio.get_running_loop()
        deadline = loop.time() + PATIENCE_S
        while True:
            entries = await self._http.get(f"{self._path}/recording/entries", params={"limit": _ENTRIES})
            screens, typed = "", ""
            for entry in entries.json() if entries.is_success else []:
                if entry["ts"] >= self._began:
                    screens += _plain(str(entry["data"].get("screen", ""))) + "\n"
                    typed += str(entry["data"].get("keys", ""))
            found = {**_parts(parts, screens), "typed": LETTERS in typed}
            if all(found.values()) or loop.time() > deadline:
                return found
            await asyncio.sleep(_LOOKS_AGAIN_S)

    async def _shows(self, step: str, browser: _Browser, wanted: str) -> bool:
        seen = await browser.sees(wanted)
        self.steps[step] = {"seen": seen}
        return seen

    async def _after_the_end(self, state: str) -> dict[str, Any]:
        """How the session stands once it came to *state*, and had the time to leave it."""
        loop = asyncio.get_running_loop()
        deadline = loop.time() + PATIENCE_S
        while _standing(await self._http.get(self._path))["lifecycle_state"] != state and loop.time() < deadline:
            await asyncio.sleep(_LOOKS_AGAIN_S)
        await asyncio.sleep(GOES_ON_S)
        return _standing(await self._http.get(self._path))

    async def _comes_back(self, browser: _Browser) -> dict[str, Any]:
        """What becomes of the session when its other side is there again."""
        if self._hosting.ends == "stopped":
            # Nobody begins it anew by himself: a program would run a second time.
            started = await self._http.post(f"{self._path}/connect")
            if started.status_code != 200:
                return {"started": started.status_code}
        greeted = await browser.sees(self._hosting.greets_with)
        await browser.socket.send(f"{QUESTION}\r")
        return {"started": 200, "greeted": greeted, "answered": await browser.sees(self._hosting.answers_with)}

    async def is_refused(self, why: str, folder: Path) -> None:
        """How the session stands once its other side turned out not to be trusted."""
        loop = asyncio.get_running_loop()
        deadline = loop.time() + PATIENCE_S
        while True:
            standing = _standing(await self._http.get(self._path))
            told_why = re.search(why, str(standing["last_error"])) is not None
            if told_why or loop.time() > deadline:
                break
            await asyncio.sleep(_LOOKS_AGAIN_S)
        self.steps["refused"] = {**standing, "why": told_why, "logged_in": (folder / LOGGED_IN).exists()}

    async def delete(self, browser: _Browser | None = None) -> None:
        self.steps["deleted"] = {"status": (await self._http.delete(self._path)).status_code}
        if browser is not None:
            self.steps["deleted"]["told"] = await browser.is_told(_GONE)
        self.steps["gone"] = {"status": (await self._http.get(self._path)).status_code}


def _standing(answer: httpx2.Response) -> dict[str, Any]:
    """What a server says of a session, as far as it is the same for all of them."""
    body = answer.json()
    return {key: body.get(key) for key in ("lifecycle_state", "connected", "last_error")}


async def _use(hosting: Hosting, base_url: str, token: str) -> tuple[Steps, str]:
    """Create a session, use it, and delete it."""
    headers = {"Authorization": f"Bearer {token}"}
    # Short, for the sockets in it: the name of one may have about a hundred characters.
    with tempfile.TemporaryDirectory(prefix="u-") as folder:
        async with (
            OTHER_SIDES[hosting.name or hosting.connector_type](Path(folder)) as connector_config,
            httpx2.AsyncClient(base_url=base_url, headers=headers, timeout=PATIENCE_S) as http,
        ):
            session = _Session(hosting, http, headers)
            if hosting.refuses is not None:
                await session.create(connector_config)
                await session.is_refused(hosting.refuses, Path(folder))
                await session.delete()
                return session.steps, ""
            if not await session.create(connector_config):
                return session.steps, ""
            async with session.opened() as browser:
                await session.use(browser)
                await session.delete(browser)
            return session.steps, browser.last_seen
