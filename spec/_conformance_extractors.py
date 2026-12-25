#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Per-language, per-category symbol extractors for spec/validate_conformance.py.

Unlike provide-telemetry's flat "one __init__.py, one go/ dir" extractors,
provide-uterm's session/hijack-client API is method-level and spread across
multiple files per language (TransportSession's methods live in
transport_session.py; connect_telnet/connect_ws are module functions in
sibling files; HijackClient's methods live in client/hijack.py). C# is
scanned like Go (PascalCase public types/methods). Rust keeps Python's
snake_case for functions. Each category in
CATEGORY_SOURCES below declares exactly where to look.
"""

from __future__ import annotations

import ast
import re
from pathlib import Path

_REPO_ROOT = Path(__file__).resolve().parent.parent

# Acronyms that Go capitalizes fully (ANSIScreen, not AnsiScreen) rather than
# title-casing like a normal word. Extend as new categories need it.
_GO_ACRONYMS: dict[str, str] = {
    "ansi": "ANSI",
    "id": "ID",
    "url": "URL",
    "ws": "WS",
}

# category -> {"python": [...], "go": [...], "csharp": [...], "rust": [...]}
# Python source: {"file": <path>, "class": <name>} or {"file": <path>, "module_functions": True}
# Go source:     {"dir": <path>, "type": <name>} or {"dir": <path>, "top_level_functions": True}
# C# source:     {"dir": <path>, "type": <name>} or {"dir": <path>, "top_level_functions": True}
# Rust source:   like Go; a type may add "trait": <name>, a public trait whose methods are part of its surface
CATEGORY_SOURCES: dict[str, dict[str, list[dict[str, object]]]] = {
    "session": {
        "python": [
            {"file": "packages/provide-uterm/src/provide/uterm/transport_session.py", "class": "TransportSession"},
            {"file": "packages/provide-uterm/src/provide/uterm/telnet_session.py", "module_functions": True},
            {"file": "packages/provide-uterm/src/provide/uterm/ws_session.py", "module_functions": True},
        ],
        "go": [
            {"dir": "packages/provide-uterm-go/termsession", "type": "TransportSession"},
            {"dir": "packages/provide-uterm-go/termsession", "top_level_functions": True},
        ],
        "csharp": [
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/TermSession", "type": "TransportSession"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/TermSession", "top_level_functions": True},
        ],
        "rust": [
            {"dir": "packages/provide-uterm-rust/src/termsession", "type": "TransportSession"},
            {"dir": "packages/provide-uterm-rust/src/termsession", "top_level_functions": True},
        ],
    },
    "hijack_client": {
        "python": [
            {"file": "packages/provide-uterm-client/src/provide/uterm/client/hijack.py", "class": "HijackClient"},
        ],
        "go": [
            {"dir": "packages/provide-uterm-go/client", "type": "HijackClient"},
        ],
        "csharp": [
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Client", "type": "HijackClient"},
        ],
        "rust": [
            {"dir": "packages/provide-uterm-rust/src/client", "type": "HijackClient"},
        ],
    },
    "emulator": {
        "python": [
            {"file": "packages/provide-uterm/src/provide/uterm/emulator.py", "class": "TerminalEmulator"},
        ],
        "go": [
            {"dir": "packages/provide-uterm-go/emulator", "type": "TerminalEmulator"},
        ],
        "csharp": [
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Emulator", "type": "TerminalEmulator"},
        ],
        "rust": [
            {"dir": "packages/provide-uterm-rust/src/emulator", "type": "TerminalEmulator"},
        ],
    },
    # Graphical-target model + tenant-scoped registry:
    #   provide.uterm.server.graphical_targets (Python)
    #   <-> packages/provide-uterm-go/graphical (Go)
    #   <-> Provide.Uterm/Server/GraphicalTargets{,.Registry,.Parsing}.cs (C#).
    # The Python/C# names (GraphicalTargetDefinition, GraphicalTargetScope,
    # InMemoryGraphicalTargetRegistry) collapse to graphical.Definition/Scope/
    # InMemoryRegistry in Go, so the type NAMES are required: false in the spec;
    # the method surface (get/list/create/update/delete/add_static, public_copy,
    # permits, parse_rfb_endpoint) is parity-enforced. Every C# type is listed
    # explicitly, as Python and Go are: _csharp_type_methods harvests methods
    # only from the file that DECLARES the named type, so a type living in a
    # sibling file contributes nothing unless it is named here. Listing one type
    # and relying on its file to hold the rest is what broke when the 845-line
    # GraphicalTargets.cs was split for the LOC cap.
    "graphical": {
        "python": [
            {
                "file": "packages/provide-uterm-server/src/provide/uterm/server/graphical_targets.py",
                "class": "GraphicalTargetDefinition",
            },
            {
                "file": "packages/provide-uterm-server/src/provide/uterm/server/graphical_targets.py",
                "class": "InMemoryGraphicalTargetRegistry",
            },
            {
                "file": "packages/provide-uterm-server/src/provide/uterm/server/graphical_targets.py",
                "class": "GraphicalTargetScope",
            },
            {
                "file": "packages/provide-uterm-server/src/provide/uterm/server/graphical_targets.py",
                "module_functions": True,
            },
        ],
        "go": [
            {"dir": "packages/provide-uterm-go/graphical", "type": "Definition"},
            {"dir": "packages/provide-uterm-go/graphical", "type": "InMemoryRegistry"},
            {"dir": "packages/provide-uterm-go/graphical", "type": "Scope"},
            {"dir": "packages/provide-uterm-go/graphical", "top_level_functions": True},
        ],
        "csharp": [
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Server", "type": "GraphicalTargetDefinition"},
            {
                "dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Server",
                "type": "InMemoryGraphicalTargetRegistry",
            },
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Server", "type": "GraphicalTargetParsing"},
        ],
        "rust": [
            {"dir": "packages/provide-uterm-rust/src/graphical", "type": "Definition"},
            {"dir": "packages/provide-uterm-rust/src/graphical", "type": "InMemoryRegistry", "trait": "Registry"},
            {"dir": "packages/provide-uterm-rust/src/graphical", "type": "Scope"},
            {"dir": "packages/provide-uterm-rust/src/graphical", "top_level_functions": True},
        ],
    },
    # Typed transport close (issue #102): which side ended a connection, how
    # the session keeps it, and what the reconnect wrapper saw last.
    #   provide.uterm.transport_close + TransportSession.close_info (core) and
    #   ReconnectingSession.last_close (client) (Python)
    #   <-> packages/provide-uterm-go/transports + termsession (Go)
    #   <-> Provide.Uterm/Transports + TermSession (C#).
    # The behaviour behind these names is pinned by close_cases in
    # spec/behavior_vectors.json, which all four ports replay.
    "transport_close": {
        "python": [
            {"file": "packages/provide-uterm/src/provide/uterm/transport_close.py", "class": "CloseInitiator"},
            {"file": "packages/provide-uterm/src/provide/uterm/transport_close.py", "class": "TransportClose"},
            {"file": "packages/provide-uterm/src/provide/uterm/transport_close.py", "class": "TransportClosedError"},
            {"file": "packages/provide-uterm/src/provide/uterm/transport_close.py", "module_functions": True},
            {"file": "packages/provide-uterm/src/provide/uterm/transport_session.py", "class": "TransportSession"},
            {
                "file": "packages/provide-uterm-client/src/provide/uterm/transports/reconnect.py",
                "class": "ReconnectingSession",
            },
        ],
        "go": [
            {"dir": "packages/provide-uterm-go/transports", "type": "CloseInitiator"},
            {"dir": "packages/provide-uterm-go/transports", "type": "TransportClose"},
            {"dir": "packages/provide-uterm-go/transports", "type": "TransportClosedError"},
            {"dir": "packages/provide-uterm-go/transports", "type": "ReconnectingTransport"},
            {"dir": "packages/provide-uterm-go/transports", "top_level_functions": True},
            {"dir": "packages/provide-uterm-go/termsession", "type": "TransportSession"},
        ],
        "csharp": [
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Transports", "type": "CloseInitiator"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Transports", "type": "TransportClose"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Transports", "type": "TransportClosedException"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/Transports", "type": "ReconnectingTransport"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/TermSession", "type": "TransportSession"},
        ],
        "rust": [
            {"dir": "packages/provide-uterm-rust/src/transports", "type": "CloseInitiator"},
            {"dir": "packages/provide-uterm-rust/src/transports", "type": "TransportClose"},
            {"dir": "packages/provide-uterm-rust/src/transports", "type": "TransportClosedError"},
            {"dir": "packages/provide-uterm-rust/src/transports", "type": "ReconnectingTransport"},
            {"dir": "packages/provide-uterm-rust/src/transports", "top_level_functions": True},
            {"dir": "packages/provide-uterm-rust/src/termsession", "type": "TransportSession"},
        ],
    },
    # Tenant-scoped auth surface: the API-key store's tenant methods + the
    # resolved Principal. provide.uterm.server.api_keys + bridge.identity
    # (Python) <-> packages/provide-uterm-go/serverauth (Go) <->
    # Provide.Uterm/ServerAuth (C#). Principal.tenant_id / ApiKeyRecord.TenantId
    # are DATA FIELDS (not methods) and the tenant/name regex is a CONSTANT, so
    # neither is method-extractable here -- those are covered by the wire-parity
    # grep table, not this spec. canonical_tenant_id is a public module function
    # in Python/Go but only a private per-file helper in C#, so it is
    # required: false.
    "tenant": {
        "python": [
            {"file": "packages/provide-uterm-server/src/provide/uterm/server/api_keys.py", "class": "ApiKeyStore"},
            {"file": "packages/provide-uterm-server/src/provide/uterm/server/api_keys.py", "module_functions": True},
            {"file": "packages/provide-uterm-server/src/provide/uterm/server/bridge/identity.py", "class": "Principal"},
        ],
        "go": [
            {"dir": "packages/provide-uterm-go/serverauth", "type": "ApiKeyStore"},
            {"dir": "packages/provide-uterm-go/serverauth", "type": "Principal"},
            {"dir": "packages/provide-uterm-go/serverauth", "top_level_functions": True},
        ],
        "csharp": [
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/ServerAuth", "type": "ApiKeyStore"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/ServerAuth", "type": "Principal"},
            {"dir": "packages/provide-uterm-csharp/src/Provide.Uterm/ServerAuth", "top_level_functions": True},
        ],
        "rust": [
            {"dir": "packages/provide-uterm-rust/src/serverauth", "type": "ApiKeyStore"},
            {"dir": "packages/provide-uterm-rust/src/serverauth", "type": "Principal"},
            {"dir": "packages/provide-uterm-rust/src/serverauth", "top_level_functions": True},
        ],
    },
}


def to_pascal_case(snake: str) -> str:
    """Convert a snake_case spec name to the Go PascalCase this repo expects.

    Known acronyms (ansi, id, url, ws) are capitalized fully rather than
    title-cased, matching idiomatic Go (ANSIScreen, not AnsiScreen).
    """
    return "".join(_GO_ACRONYMS.get(part.lower(), part.capitalize()) for part in snake.split("_"))


def _python_class_methods(file_path: Path, class_name: str) -> set[str]:
    """Return {class_name} plus its non-underscore-prefixed method names.

    The class name itself is only included if a matching ClassDef is actually
    found (so a typo'd/renamed class shows up as "missing", not silently
    present). Also picks up simple method aliases
    (``update_seq = screen_change_seq``), which are class-body assignments
    rather than ``def`` statements.
    """
    if not file_path.is_file():
        return set()
    tree = ast.parse(file_path.read_text(encoding="utf-8"))
    for node in ast.iter_child_nodes(tree):
        if isinstance(node, ast.ClassDef) and node.name == class_name:
            names: set[str] = {class_name}
            for item in ast.iter_child_nodes(node):
                if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)) and not item.name.startswith("_"):
                    names.add(item.name)
                elif isinstance(item, ast.Assign):
                    names |= {t.id for t in item.targets if isinstance(t, ast.Name) and not t.id.startswith("_")}
            return names
    return set()


def _python_module_functions(file_path: Path) -> set[str]:
    """Return the non-underscore-prefixed top-level function names in file_path."""
    if not file_path.is_file():
        return set()
    tree = ast.parse(file_path.read_text(encoding="utf-8"))
    return {
        node.name
        for node in ast.iter_child_nodes(tree)
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and not node.name.startswith("_")
    }


def get_python_exports(category: str, repo_root: Path | None = None) -> set[str]:
    """Union every Python source's exported names for the given category."""
    repo_root = repo_root or _REPO_ROOT
    names: set[str] = set()
    for source in CATEGORY_SOURCES.get(category, {}).get("python", []):
        file_path = repo_root / str(source["file"])
        if source.get("module_functions"):
            names |= _python_module_functions(file_path)
        elif "class" in source:
            names |= _python_class_methods(file_path, str(source["class"]))
    return names


def _go_files(dir_path: Path) -> list[Path]:
    if not dir_path.is_dir():
        return []
    return [p for p in sorted(dir_path.glob("*.go")) if not p.name.endswith("_test.go")]


def _go_type_methods(dir_path: Path, type_name: str) -> set[str]:
    """Return {type_name} plus exported method names with a receiver of
    type_name (pointer or value).

    type_name is only included if a matching ``type Name ...`` declaration is
    actually found (so a typo'd/renamed type shows up as "missing", not
    silently present).
    """
    method_pattern = re.compile(rf"^func \(\w+ \*?{re.escape(type_name)}\) ([A-Z]\w*)\(", re.MULTILINE)
    type_pattern = re.compile(rf"^type {re.escape(type_name)}\b", re.MULTILINE)
    names: set[str] = set()
    found_type = False
    for go_file in _go_files(dir_path):
        text = go_file.read_text(encoding="utf-8")
        names |= set(method_pattern.findall(text))
        found_type = found_type or bool(type_pattern.search(text))
    if found_type:
        names.add(type_name)
    return names


def _go_top_level_functions(dir_path: Path) -> set[str]:
    """Return exported top-level (no receiver) function names in dir_path."""
    pattern = re.compile(r"^func ([A-Z]\w*)\(", re.MULTILINE)
    names: set[str] = set()
    for go_file in _go_files(dir_path):
        names |= set(pattern.findall(go_file.read_text(encoding="utf-8")))
    return names


def get_go_exports(category: str, repo_root: Path | None = None) -> set[str]:
    """Union every Go source's exported names for the given category."""
    repo_root = repo_root or _REPO_ROOT
    names: set[str] = set()
    for source in CATEGORY_SOURCES.get(category, {}).get("go", []):
        dir_path = repo_root / str(source["dir"])
        if source.get("top_level_functions"):
            names |= _go_top_level_functions(dir_path)
        elif "type" in source:
            names |= _go_type_methods(dir_path, str(source["type"]))
    return names


def _csharp_files(dir_path: Path) -> list[Path]:
    if not dir_path.is_dir():
        return []
    return sorted(dir_path.rglob("*.cs"))


# public [static|virtual|override|required] Type Name { ... }  or  => ...
# A C# property is the idiomatic spelling of a Python @property (close_info ->
# CloseInfo), so it satisfies a spec function name the way a method does.
_CSHARP_PROPERTY_PATTERN = re.compile(
    r"^\s*public\s+(?:static\s+|virtual\s+|override\s+|required\s+)*"
    r"(?!(?:class|record|enum|struct|interface|sealed|abstract|partial|const|readonly|event|delegate)\b)"
    r"[\w.<>\[\]?,]+\s+([A-Z]\w*)\s*(?:\{|=>|$)",
    re.MULTILINE,
)


def _csharp_type_methods(dir_path: Path, type_name: str) -> set[str]:
    """Return {type_name} plus public method and property names declared on type_name.

    Matches `public ... TypeName` / `public sealed class TypeName` (or a record
    or enum of that name), methods of the form `public ... Name(` and
    properties of the form `public Type Name {` / `=>` inside the scanned
    files. PascalCase names only (same convention as Go).
    """
    type_pattern = re.compile(
        rf"\b(?:public\s+)?(?:sealed\s+|abstract\s+|static\s+)*(?:class|record|enum)\s+{re.escape(type_name)}\b"
    )
    # public [async] [static] ReturnType MethodName(  -- ReturnType is either a
    # normal token sequence or a tuple type "(string Host, int Port)".
    method_pattern = re.compile(
        r"^\s*public\s+(?:async\s+)?(?:static\s+)?"
        r"(?:\([^)]*\)\s+|(?:[\w.<>\[\]?,]+\s+)+)"
        r"([A-Z]\w*)\s*\(",
        re.MULTILINE,
    )
    names: set[str] = set()
    found_type = False
    for cs_file in _csharp_files(dir_path):
        text = cs_file.read_text(encoding="utf-8")
        if type_pattern.search(text):
            found_type = True
            names |= set(method_pattern.findall(text))
            names |= set(_CSHARP_PROPERTY_PATTERN.findall(text))
    if found_type:
        names.add(type_name)
    return names


def _csharp_top_level_functions(dir_path: Path) -> set[str]:
    """Return public static method names in dir_path (PascalCase only)."""
    # public static [async] ReturnType Name(
    pattern = re.compile(
        r"^\s*public\s+static\s+(?:async\s+)?(?:[\w.<>\[\]?,]+\s+)+([A-Z]\w*)\s*\(",
        re.MULTILINE,
    )
    names: set[str] = set()
    for cs_file in _csharp_files(dir_path):
        names |= set(pattern.findall(cs_file.read_text(encoding="utf-8")))
    return names


def get_csharp_exports(category: str, repo_root: Path | None = None) -> set[str]:
    """Union every C# source's exported names for the given category."""
    repo_root = repo_root or _REPO_ROOT
    names: set[str] = set()
    for source in CATEGORY_SOURCES.get(category, {}).get("csharp", []):
        dir_path = repo_root / str(source["dir"])
        if source.get("top_level_functions"):
            names |= _csharp_top_level_functions(dir_path)
        elif "type" in source:
            names |= _csharp_type_methods(dir_path, str(source["type"]))
    return names


def _rust_files(dir_path: Path) -> list[Path]:
    """The sources of a module, without its test modules."""
    if not dir_path.is_dir():
        return []
    return [
        path
        for path in sorted(dir_path.rglob("*.rs"))
        if not any(part.split(".")[0].split("_")[0] == "tests" for part in path.relative_to(dir_path).parts)
    ]


def _rust_type_methods(dir_path: Path, type_name: str, trait: str | None) -> set[str]:
    """Return {type_name} plus the public methods of its inherent impl blocks.

    With *trait*, the methods of that trait's impl for the type count too: a
    trait's methods carry no ``pub`` of their own. rustfmt, which CI enforces,
    puts ``impl`` and the brace that ends it in the first column and a method
    at four spaces, so a block is what lies between.
    """
    name = re.escape(type_name)
    type_pattern = re.compile(rf"^pub (?:struct|enum) {name}\b", re.MULTILINE)

    def block_pattern(implemented: str) -> re.Pattern[str]:
        return re.compile(
            rf"^impl(?:<[^\n]*>)? {implemented}{name}(?:<[^\n]*>)? \{{$(.*?)^\}}$", re.MULTILINE | re.DOTALL
        )

    blocks = [(block_pattern(""), r"pub ")]
    if trait is not None:
        blocks.append((block_pattern(rf"(?:\w+::)*{re.escape(trait)} for "), ""))
    names: set[str] = set()
    found_type = False
    for rs_file in _rust_files(dir_path):
        text = rs_file.read_text(encoding="utf-8")
        found_type = found_type or bool(type_pattern.search(text))
        for block, visibility in blocks:
            method = re.compile(rf"^    {visibility}(?:const )?(?:async )?fn (\w+)", re.MULTILINE)
            for body in block.findall(text):
                names |= set(method.findall(body))
    if found_type:
        names.add(type_name)
    return names


def _rust_top_level_functions(dir_path: Path) -> set[str]:
    """Return the public free functions of a module."""
    pattern = re.compile(r"^pub (?:const )?(?:async )?fn (\w+)", re.MULTILINE)
    names: set[str] = set()
    for rs_file in _rust_files(dir_path):
        names |= set(pattern.findall(rs_file.read_text(encoding="utf-8")))
    return names


def get_rust_exports(category: str, repo_root: Path | None = None) -> set[str]:
    """Union every Rust source's exported names for the given category."""
    repo_root = repo_root or _REPO_ROOT
    names: set[str] = set()
    for source in CATEGORY_SOURCES.get(category, {}).get("rust", []):
        dir_path = repo_root / str(source["dir"])
        if source.get("top_level_functions"):
            names |= _rust_top_level_functions(dir_path)
        elif "type" in source:
            trait = source.get("trait")
            names |= _rust_type_methods(dir_path, str(source["type"]), None if trait is None else str(trait))
    return names
