#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""``uterm gateway`` and ``uterm ssh-key``."""

from __future__ import annotations

import asyncio
import sys
import threading
import time
import tomllib
from http.server import BaseHTTPRequestHandler, HTTPServer
from secrets import token_hex
from typing import TYPE_CHECKING, Any
from unittest import mock

import jwt
import pytest

from provide.uterm.cli import main
from provide.uterm.cli import ssh_key as ssh_key_cli
from provide.uterm.gateway import server_client, ssh_server
from provide.uterm.gateway.key_files import HOST_KEY_FILE, PASS_KEY_FILE, create_keys, load_keys
from provide.uterm.gateway.server_client import NoAnswerError, Visitor
from provide.uterm.server.config import config_from_mapping
from tests.gateway.live import live, new_key

if TYPE_CHECKING:
    from pathlib import Path

    import asyncssh

SIGNING_KEY = token_hex(32)
JWT = {
    "mode": "jwt",
    "header_mode_acknowledged": False,
    "jwt_public_key_pem": SIGNING_KEY,
    "jwt_algorithms": ["HS256"],
    "jwt_issuer": "test-issuer",
    "jwt_audience": "test-audience",
}


def _token(subject: str = "alice", role: str = "operator") -> str:
    now = int(time.time())
    claims = {
        "sub": subject,
        "roles": [role],
        "iss": JWT["jwt_issuer"],
        "aud": JWT["jwt_audience"],
        "iat": now,
        "nbf": now,
        "exp": now + 600,
    }
    return jwt.encode(claims, SIGNING_KEY, algorithm="HS256")


def _failed(capsys: pytest.CaptureFixture[str], *argv: str) -> str:
    """What a command says that fails."""
    with pytest.raises(SystemExit) as ended:
        main(list(argv))
    assert ended.value.code == 1
    shown = capsys.readouterr()
    assert shown.out == ""
    return shown.err


# --- uterm gateway init ----------------------------------------------------------


def test_init_says_what_the_server_has_to_know(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    main(["gateway", "init", str(tmp_path / "office")])
    said = capsys.readouterr().out
    keys = load_keys(tmp_path / "office")
    lines = said[said.index("[[auth.gateways]]") : said.index("The fingerprint of")]
    [gateway] = tomllib.loads(lines)["auth"]["gateways"]
    assert gateway == {"id": "office", "public_key": keys.public_pem}
    # And the server takes it.
    config_from_mapping({"auth": {"gateways": [gateway]}})
    assert keys.host_key_fingerprint in said
    assert keys.host_key_line in said
    for name in (PASS_KEY_FILE, HOST_KEY_FILE):
        secret = (tmp_path / "office" / name).read_text().splitlines()[1]
        assert secret not in said


def test_a_directory_that_names_no_gateway_gives_a_plain_id(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    main(["gateway", "init", str(tmp_path / "My Keys")])
    assert '\nid = "gateway"\n' in capsys.readouterr().out


def test_init_overwrites_nothing(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    before = create_keys(tmp_path / "office").public_pem
    said = _failed(capsys, "gateway", "init", str(tmp_path / "office"))
    assert said == f"error: {tmp_path / 'office' / PASS_KEY_FILE} is there already, and stays as it is\n"
    assert load_keys(tmp_path / "office").public_pem == before


def test_init_says_why_it_cannot_write(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (tmp_path / "file").write_text("")
    assert "Not a directory" in _failed(capsys, "gateway", "init", str(tmp_path / "file" / "x"))


# --- uterm gateway run -----------------------------------------------------------


@pytest.mark.parametrize(
    ("changed", "said"),
    [
        ({"--server": "http://uterm.example.com"}, "must be https"),
        ({"--id": "Office"}, "a gateway's id is"),
        ({"--ca": "missing.pem"}, "No such file"),
        ({"--keys": "missing"}, "No such file"),
    ],
)
def test_run_says_what_is_wrong_before_it_begins(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], changed: dict[str, str], said: str
) -> None:
    create_keys(tmp_path)
    options = {"--server": "https://uterm.example.com", "--id": "office", "--keys": str(tmp_path)} | changed
    assert said in _failed(capsys, "gateway", "run", *(word for option in options.items() for word in option))


def test_run_says_which_package_is_missing(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    create_keys(tmp_path)
    with mock.patch.dict(sys.modules, {"provide.uterm.gateway.server_client": None}):
        said = _failed(capsys, "gateway", "run", "--server", "https://h", "--id", "office", "--keys", str(tmp_path))
    assert "pip install 'provide-uterm-server[gateway]'" in said


def test_run_says_that_the_server_has_no_ssh_login_and_does_not_begin(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    keys, asked = create_keys(tmp_path), []

    class Edge(BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            asked.append((self.path, self.headers["Authorization"].split(" ")))
            self.send_response(404)
            self.send_header("Content-Length", "9")
            self.end_headers()
            self.wfile.write(b"not found")

        def log_message(self, *_said: object) -> None:
            pass

    edge = HTTPServer(("127.0.0.1", 0), Edge)
    threading.Thread(target=edge.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{edge.server_port}/x"
    begin = mock.Mock(side_effect=AssertionError("it began"))
    try:
        with mock.patch.object(ssh_server, "listen", begin):
            said = _failed(capsys, "gateway", "run", "--server", f"{url}/", "--id", "office", "--keys", str(tmp_path))
    finally:
        edge.shutdown()
        edge.server_close()
    assert said.splitlines()[-1] == f"error: {url} has no SSH login"
    [(path, (scheme, token))] = asked
    assert (path, scheme) == ("/x/api/gateway/key", "UtermGateway")
    # It asks about a key that nobody has registered: that of the gateway itself.
    claims = jwt.decode(token, options={"verify_signature": False})
    assert (claims["act"], claims["fp"]) == ("key", keys.host_key_fingerprint)


def test_run_lets_people_in_until_it_is_told_to_stop(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    keys, begun = create_keys(tmp_path), []
    listen = ssh_server.listen

    async def and_stop(server: Any, given: Any, bind: str, port: int) -> Any:
        assert (bind, port, given.public_pem) == ("127.0.0.1", 0, keys.public_pem)
        acceptor = await listen(server, given, bind, port)
        begun.append((server, acceptor.get_port()))
        reader, writer = await asyncio.open_connection(bind, acceptor.get_port())
        assert (await reader.readline()).startswith(b"SSH-2.0-")
        writer.close()

        async def interrupted() -> None:
            raise KeyboardInterrupt

        acceptor.wait_closed = interrupted
        return acceptor

    argv = ["gateway", "run", "--server", "http://localhost:9/x/", "--id", "office", "--keys", str(tmp_path)]
    with mock.patch.object(ssh_server, "listen", and_stop):
        main([*argv, "--bind", "127.0.0.1", "--port", "0"])
    [(server, port)] = begun
    said = capsys.readouterr().out
    assert (
        said
        == f"uterm gateway  ssh://127.0.0.1:{port}  ->  http://localhost:9/x\nhost key  {keys.host_key_fingerprint}\n"
    )
    assert server._http.is_closed
    with pytest.raises(OSError, match=r"."):
        asyncio.run(asyncio.open_connection("127.0.0.1", port))


# --- uterm ssh-key ---------------------------------------------------------------


class Account:
    """The commands of somebody who is signed in at a server."""

    def __init__(self, url: str, directory: Path, capsys: pytest.CaptureFixture[str], token: str) -> None:
        self.url, self.directory, self.capsys = url, directory, capsys
        self.token = directory / f"token-{len(list(directory.iterdir()))}"
        self.token.write_text(token)

    def file(self, key: asyncssh.SSHKey, comment: str = "") -> Path:
        path = self.directory / "id.pub"
        path.write_text(f"{key.export_public_key().decode().strip()} {comment}\n")
        return path

    async def run(self, *argv: Any, status: int | None = None) -> str:
        """What a command prints; with a *status* it fails."""
        words = ["ssh-key", *map(str, argv), "--server", self.url, "--token-file", str(self.token)]
        ended: Any = None
        try:
            await asyncio.to_thread(main, words)
        except SystemExit as exc:
            ended = exc.code
        assert ended == status
        shown = self.capsys.readouterr()
        return shown.out if status is None else shown.err


async def test_a_person_adds_sees_and_removes_a_key(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    key = new_key()
    fingerprint = key.get_fingerprint()
    async with live(tmp_path / "gateway", **JWT) as at:
        alice = Account(at.url, tmp_path, capsys, _token())
        assert await alice.run("list") == "no keys\n"
        shown = await alice.run("add", alice.file(key, "alice on her laptop"))
        assert shown == f"{fingerprint}  alice on her laptop\n    alice (operator)\n"
        assert await alice.run("list") == shown
        assert await at.gateway.is_known(Visitor(fingerprint, "192.0.2.7"))
        assert await alice.run("add", alice.file(key), status=1) == "error: this key is registered already\n"
        assert await alice.run("remove", fingerprint) == f"removed {fingerprint}\n"
        assert await alice.run("remove", fingerprint, status=1) == "error: unknown SSH key\n"
        # By its file, and with a name of its own: the comment, else that of the file.
        assert "  id\n" in await alice.run("add", alice.file(key))
        assert await alice.run("remove", alice.file(key)) == f"removed {fingerprint}\n"
        assert "  work\n" in await alice.run("add", alice.file(key, "x"), "--name", "work")
        await alice.run("remove", fingerprint)
        assert "  id\n" in await alice.run("add", alice.file(key, "x" * 65))


async def test_an_admin_adds_a_key_for_a_program(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    key = new_key()
    async with live(tmp_path / "gateway", **JWT) as at:
        root = Account(at.url, tmp_path, capsys, _token("root", "admin"))
        alice = Account(at.url, tmp_path, capsys, _token())
        file = root.file(key, "deploy")
        given = ("--subject", "deploy-bot", "--role", "viewer", "--days", "30")
        assert await alice.run("add", file, *given, status=1) == "error: admin role required\n"
        for left_out in range(0, 6, 2):
            said = await root.run("add", file, *given[:left_out], *given[left_out + 2 :], status=1)
            assert said == "error: a key for somebody else needs --subject, --role and --days\n"
        shown = await root.run("add", file, *given)
        until = time.strftime("%Y-%m-%d", time.gmtime(time.time() + 30 * 86_400))
        assert shown == f"{key.get_fingerprint()}  deploy\n    deploy-bot (viewer), until {until}\n"
        assert await root.run("list") == "no keys\n"
        assert await root.run("list", "--all") == shown
        assert await alice.run("list", "--all", status=1) == "error: admin role required\n"


async def test_a_private_key_never_leaves_the_machine(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    file = tmp_path / "id"
    file.write_bytes(new_key().export_private_key())
    anybody = Account("https://127.0.0.1:9", tmp_path, capsys, "token")
    with mock.patch.object(server_client, "ask", side_effect=AssertionError("it was sent")):
        for action in ("add", "remove"):
            said = await anybody.run(action, file, status=1)
            assert said.startswith(f"error: {file}: ")
            assert "private" in said
        assert "No such file" in await anybody.run("add", tmp_path / "missing", status=1)


async def test_a_token_goes_to_no_unsafe_address(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    with mock.patch.object(server_client, "ask", side_effect=AssertionError("it was sent")):
        for url in ("http://uterm.example.com", "ftp://127.0.0.1", "https://h/?x"):
            assert (await Account(url, tmp_path, capsys, "token").run("list", status=1)).startswith("error: ")
        nobody = Account("https://h", tmp_path, capsys, "")
        assert await nobody.run("list", status=1) == "error: sign in first: give --token or --token-file\n"
        assert "No such file" in await nobody.run("list", "--token", "x", "--ca", "missing", status=1)


@pytest.mark.parametrize(
    ("answer", "said"),
    [
        ((404, {"detail": "Not Found"}), "this server has no SSH gateway"),
        ((502, ["x"]), "the server answers 502"),
        ((422, {"detail": "a\x1b[2Jb"}), "a[2Jb"),
        ((422, {}), "the server answers 422"),
        (NoAnswerError(), "https://h does not answer"),
    ],
)
async def test_why_it_did_not_work(tmp_path: Path, capsys: pytest.CaptureFixture[str], answer: Any, said: str) -> None:
    result = {"side_effect": answer} if isinstance(answer, Exception) else {"return_value": answer}
    with mock.patch.object(server_client, "ask", mock.AsyncMock(**result)) as ask:
        assert await Account("https://h/", tmp_path, capsys, "tok").run("list", status=1) == f"error: {said}\n"
    assert ask.await_args is not None
    assert ask.await_args.args[1:] == ("GET", "https://h/api/ssh-keys", "Bearer tok")


def test_a_key_that_is_not_good_any_more_says_so(capsys: pytest.CaptureFixture[str]) -> None:
    key = {"fingerprint": "SHA256:x", "name": "a", "subject_id": "alice", "role": "viewer", "expires_at": None}
    key["tenant_id"] = None
    ssh_key_cli._show([key | {"refused": why} for why in (None, "idle_key", "expired_key", "other")])
    assert [line for line in capsys.readouterr().out.splitlines() if line.startswith(" ")] == [
        "    alice (viewer)",
        "    alice (viewer); NOT GOOD until its holder signs in",
        "    alice (viewer); EXPIRED",
        "    alice (viewer); other",
    ]
    ssh_key_cli._show([key | {"refused": None, "tenant_id": "acme"}])
    assert capsys.readouterr().out.endswith("\n    alice of acme (viewer)\n")


def test_ssh_key_says_which_package_is_missing(capsys: pytest.CaptureFixture[str]) -> None:
    with mock.patch.dict(sys.modules, {"provide.uterm.gateway.server_client": None}):
        assert "pip install 'provide-uterm-server[gateway]'" in _failed(capsys, "ssh-key", "list")


def test_interrupt_during_startup_closes_the_client(tmp_path: Path) -> None:
    create_keys(tmp_path)
    with (
        mock.patch.object(
            server_client.ServerClient, "is_known", autospec=True, side_effect=KeyboardInterrupt
        ) as probe,
        mock.patch.object(ssh_server, "listen") as listen,
    ):
        main(["gateway", "run", "--server", "https://h", "--id", "office", "--keys", str(tmp_path)])
    assert probe.await_args is not None
    assert probe.await_args.args[0]._http.is_closed
    listen.assert_not_called()


async def test_remove_quotes_the_fingerprint_as_one_path_segment(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    fingerprint = "SHA256:a/b+c"
    with mock.patch.object(server_client, "ask", return_value=(200, {})) as ask:
        account = Account("https://h/base/", tmp_path, capsys, "tok")
        assert await account.run("remove", fingerprint) == f"removed {fingerprint}\n"
    assert ask.await_args is not None
    assert ask.await_args.args[1:] == ("DELETE", "https://h/base/api/ssh-keys/SHA256%3Aa%2Fb%2Bc", "Bearer tok")
