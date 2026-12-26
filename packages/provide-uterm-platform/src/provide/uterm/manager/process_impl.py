#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Agent process management for the generic swarm manager.

The low-level spawn/stop group (``spawn_agent``, ``_spawn_process``,
``_spawn_platform_kwargs``, ``_build_preexec_rlimit_fn``, ``_stop_process_tree``)
is split out into the sibling ``process_impl_spawn.py`` to keep both files under
500 LOC; the class methods here are thin wrappers forwarding to module-level
functions there (each taking ``self``). The ``asyncio.sleep``-driven
``spawn_swarm``/``monitor_processes`` and the six ``@staticmethod`` helpers stay
on the class in THIS module (the sleep users depend on the conftest patching
``process_impl.asyncio.sleep`` by module path; the staticmethods are
mutmut-skipped via their decorator). The public import surface is unchanged.

Mutation-enforced at killed==100 (see [tool.mutmut].source_paths, which lists
both this file and ``process_impl_spawn.py``). The 6 @staticmethod
helpers are mutmut-skipped (decorator skip); the mutable surface is the undecorated
instance methods. A manager-dir conftest.py autouse fixture blanket-mocks
subprocess.Popen / os.killpg during mutation runs (keyed on MUTANT_UNDER_TEST)
so a guard-defeat mutant can never spawn a real child into mutmut's os.wait() reaper, and a
zero-delay-yielding asyncio.sleep so spawn_swarm/monitor mutants fail fast (no busy-spin)
instead of timing out. The dedicated kill-suite is split across
tests/manager/manager/test_process_kill_part0*.py (each <500 LOC); 28 documented
equivalents are excused via mutation_equivalents.toml.

mutmut classifies a mutant as ``timeout`` purely on wall-clock — it SIGXCPU's a run that
exceeds ``(estimated_test_time + 1) * 15``s, where the estimate is measured single-threaded
during the stats phase. On a loaded GitHub runner one of these documented-equivalent mutants
reliably crosses that bound (its covering pytest run is dominated by fixed startup/import
overhead relative to a tiny estimate), surfacing on CI as one ``timeout`` instead of the
``survived`` it shows locally. Because that mutant is PROVEN unkillable, the timeout is the
same fact as ``survived`` (not killed, and cannot be) surfaced by CI timing — so
scripts/run_mutation_gate.py excuses ``timeout`` for ALLOWLISTED mutants only (a
non-allowlisted timeout, which could hide a real kill gap, still fails the gate). The 90s
pytest --timeout is a secondary backstop that turns a truly-hung covering test into a fast
failure instead of stalling the worker (see [tool.mutmut].pytest_add_cli_args).
"""

from __future__ import annotations

import asyncio
import contextlib
import inspect
import os
import re
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any, TypedDict

import yaml  # type: ignore[import-untyped]
from provide.telemetry import get_logger

from provide.uterm.manager.auth import derive_agent_token
from provide.uterm.manager.constants import TERMINAL_STATES
from provide.uterm.manager.ext import (
    EVENT_AGENT_KILLED,
    AgentSpawnPolicyGate,
    NoOpAgentSpawnPolicyGate,
)

if TYPE_CHECKING:
    from collections.abc import Callable, Coroutine

    from provide.uterm.manager.core import AgentManager
    from provide.uterm.manager.models import AgentStatusBase
    from provide.uterm.manager.protocols import WorkerRegistryPlugin

from provide.uterm.manager._monitor import (
    _STOP_TIMEOUT_S,
    _cleanup_old_worker_logs,
    _handle_bust_respawn,
    _handle_desired_state,
    _handle_exited_processes,
    _handle_heartbeat_timeouts,
    _handle_stale_queued,
)

logger = get_logger(__name__)
_AGENT_ID_RE = re.compile(r"^agent_(\d+)$")

__all__ = [
    "_STOP_TIMEOUT_S",
    "AgentProcessManager",
    "inspect",
    "os",
    "signal",
    "subprocess",
    "sys",
]


class _PopenPlatformKwargs(TypedDict, total=False):
    creationflags: int
    start_new_session: bool
    preexec_fn: Any


# Allowlist of env vars forwarded to worker subprocesses.
_WORKER_ENV_PASSTHROUGH = frozenset(
    {
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LC_MESSAGES",
        "TMPDIR",
        "TMP",
        "TEMP",
        "PYTHONPATH",
        "PYTHONHOME",
        "VIRTUAL_ENV",
        # Windows: without these, spawned python.exe/node.exe children can fail
        # unpredictably (winsock/CryptoAPI init and DLL/COM lookups depend on
        # SYSTEMROOT; PATH alone is not sufficient).
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "COMSPEC",
        "WINDIR",
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
    }
)


class AgentProcessManager:
    """Manages agent process spawning, monitoring, and termination."""

    def __init__(
        self,
        manager: AgentManager,
        *,
        worker_registry: dict[str, WorkerRegistryPlugin] | None = None,
        log_dir: str = "",
    ):
        self.manager = manager
        self._worker_registry = worker_registry or {}
        self._log_dir = log_dir
        self._spawn_tasks: list[asyncio.Task[Any]] = []
        #: The agents whose process is being started, each until it is entered.
        self._starting: dict[str, asyncio.Task[str]] = {}
        #: What waits for an agent to end, to start it again.
        self._restarting: dict[str, asyncio.Task[None]] = {}
        #: The look at the whole fleet that is being taken.
        self._round: asyncio.Task[None] | None = None
        self._closing = False
        self._queued_since: dict[str, float] = {}
        self._queued_launch_delay: float = 30.0
        self._next_agent_index: int = 0
        self._spawn_name_style: str = "random"
        self._spawn_name_base: str = ""
        self._last_spawn_config: str | None = None
        self._policy_gate: AgentSpawnPolicyGate = NoOpAgentSpawnPolicyGate()
        self._try_set_subreaper()

    def set_policy_gate(self, gate: AgentSpawnPolicyGate) -> None:
        """Set the external policy gate for agent spawning."""
        self._policy_gate = gate

    @staticmethod
    def _try_set_subreaper() -> None:
        """Mark this process as a subreaper on Linux.

        When set, orphaned grandchild processes are reparented to us instead of
        init, ensuring ``_stop_process_tree`` can reap them even if the direct
        child called ``setsid()`` or otherwise changed its process group.
        Best-effort — silently ignored on non-Linux or unprivileged systems.
        """
        if sys.platform != "linux":
            return
        try:
            import ctypes

            pr_set_child_subreaper = 36
            libc = ctypes.CDLL("libc.so.6", use_errno=True)
            rc = libc.prctl(pr_set_child_subreaper, 1, 0, 0, 0)
            if rc == 0:
                logger.debug("subreaper_set")
        except Exception:  # noqa: S110 — best-effort prctl; fall back to killpg-only when unavailable
            pass

    @staticmethod
    def _parse_agent_index(agent_id: str) -> int | None:
        match = _AGENT_ID_RE.match(str(agent_id).strip())
        if not match:
            return None
        return int(match.group(1))

    def sync_next_agent_index(self) -> int:
        max_seen = -1
        for known_id in set(self.manager.agents) | set(self.manager.processes):
            idx = self._parse_agent_index(known_id)
            if idx is not None:
                max_seen = max(max_seen, idx)
        self._next_agent_index = max(self._next_agent_index, max_seen + 1)
        return self._next_agent_index

    def note_agent_id(self, agent_id: str) -> None:
        idx = self._parse_agent_index(agent_id)
        if idx is None:
            return
        self._next_agent_index = max(self._next_agent_index, idx + 1)

    def allocate_agent_id(self) -> str:
        idx = self.sync_next_agent_index()
        # Bounded so the allocator can never spin forever on inconsistent state:
        # sync_next_agent_index() returns an index past every known id, so the very
        # first candidate is free, and at most one attempt per already-known id is
        # ever needed. The +1 margin keeps the first attempt available even when no
        # ids are known.
        for _ in range(len(self.manager.agents) + len(self.manager.processes) + 1):
            candidate = f"agent_{idx:03d}"
            if candidate not in self.manager.agents and candidate not in self.manager.processes:
                self._next_agent_index = idx + 1
                return candidate
            idx += 1  # pragma: no cover - requires concurrent mutation between sync/allocate
        raise RuntimeError("agent id allocation exhausted")  # pragma: no cover

    async def cancel_spawn(self) -> bool:
        tasks = [t for t in self._spawn_tasks if not t.done()]
        self._spawn_tasks = []
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        await self._settled(*self._starting)
        # Nobody starts these any more. Left as they are, they would be started
        # later all the same.
        waiting = [agent.agent_id for agent in self.manager.agents.values() if self._is_queued(agent)]
        for agent_id in waiting:
            self._never_started(agent_id, state="stopped", exit_reason="launch_cancelled")
        if waiting:
            await self.manager.broadcast_status()
        return bool(tasks)

    @staticmethod
    def _is_queued(agent: AgentStatusBase | None) -> bool:
        """Whether an agent waits for this manager to start it. A worker may say it is queued as well."""
        return agent is not None and agent.state == "queued" and agent.pid == 0

    def _never_started(self, agent_id: str, **fields: Any) -> None:
        """Note what became of an agent instead, unless somebody else has started or removed it meanwhile."""
        agent = self.manager.agents.get(agent_id)
        if agent is not None and self._is_queued(agent):
            agent.stopped_at = time.time()
            for name, value in fields.items():
                setattr(agent, name, value)

    async def _settled(self, *agent_ids: str) -> None:
        """Wait until none of the agents is being started any more."""
        starts = [self._starting[agent_id] for agent_id in agent_ids if agent_id in self._starting]
        if starts:
            await asyncio.wait(starts)

    def is_coming(self, agent_id: str) -> bool:
        """Whether an agent is being started, or will be once it has ended."""
        return agent_id in self._starting or agent_id in self._restarting

    async def start_spawn_swarm(
        self,
        config_paths: list[str],
        *,
        group_size: int = 1,
        group_delay: float = 12.0,
        cancel_existing: bool = True,
        name_style: str = "random",
        name_base: str = "",
    ) -> None:
        self._spawn_tasks = [t for t in self._spawn_tasks if not t.done()]
        if cancel_existing:
            await self.cancel_spawn()
        task = asyncio.create_task(
            self.spawn_swarm(
                config_paths,
                group_size=group_size,
                group_delay=group_delay,
                name_style=name_style,
                name_base=name_base,
            )
        )
        self._spawn_tasks.append(task)

    async def _load_worker_type(self, config_path: str) -> tuple[str, dict[str, Any]]:
        """Load worker_type and raw config dict from a YAML config file."""
        raw: dict[str, Any] = {}
        try:
            raw_text = await asyncio.to_thread(Path(config_path).read_text)
            raw = yaml.safe_load(raw_text) or {}
            # No .get() default: the `or "default"` already covers an absent key, and
            # a redundant default only breeds equivalent mutants (dropped or None'd,
            # identical either way) that a loaded machine can spuriously "kill".
            worker_type = str(raw.get("worker_type") or "default")
        except Exception as exc:
            logger.warning("worker_type_read_failed", config_path=config_path, error=str(exc))
            worker_type = "default"
        return worker_type, raw

    def _get_registry_entry(self, worker_type: str, config_path: str) -> Any:
        """Resolve the worker registry entry for *worker_type*.

        Falls back to the sole registered entry when worker_type is 'default'.
        """
        registry_entry = self._worker_registry.get(worker_type)
        if registry_entry is None:
            if len(self._worker_registry) == 1 and worker_type == "default":
                return next(iter(self._worker_registry.values()))
            raise RuntimeError(
                f"Unknown worker_type {worker_type!r} in {config_path}. Registered: {sorted(self._worker_registry)}"
            )
        return registry_entry

    def _build_worker_env(
        self,
        env_prefix: str,
        agent_entry: Any,
        registry_entry: Any,
        raw_config: dict[str, Any],
        agent_id: str,
    ) -> dict[str, str]:
        """Build the environment dict for a worker subprocess."""
        env = {k: v for k, v in os.environ.items() if k.startswith(env_prefix) or k in _WORKER_ENV_PASSTHROUGH}
        self._scope_worker_tokens(env, agent_id)
        if self._spawn_name_style:
            env[f"{env_prefix}NAME_STYLE"] = self._spawn_name_style
        if self._spawn_name_base:
            env[f"{env_prefix}NAME_BASE"] = self._spawn_name_base
        if agent_entry is not None:
            registry_entry.configure_worker_env(env, agent_entry, self.manager, raw_config=raw_config)
        return env

    def _scope_worker_tokens(self, env: dict[str, str], agent_id: str) -> None:
        """Down-scope the manager tokens in a worker subprocess environment.

        A worker only needs to self-report; it must never inherit the omnipotent
        operator token (a compromised worker could then spawn/kill the fleet).
        When a low-privilege fleet worker token is configured, it is used as an
        HMAC secret to derive a token bound to THIS worker's ``agent_id`` (see
        ``derive_agent_token``) and that derived token is injected under the
        manager API-token var the worker's client reads. The raw fleet secret
        is stripped so it never reaches the child — a worker thus holds only a
        token it cannot use to impersonate another agent. When no worker token
        is configured, behaviour is unchanged (operator token forwarded),
        preserving backward compatibility.
        """
        config = self.manager.config
        operator_var = config.auth_token_env_var
        worker_var = getattr(config, "auth_worker_token_env_var", "UTERM_MANAGER_WORKER_TOKEN")
        worker_token = os.environ.get(worker_var, "").strip()
        if worker_token:
            env[operator_var] = derive_agent_token(worker_token, agent_id)
        # The raw worker-token var is a manager-side secret; never forward it.
        env.pop(worker_var, None)

    async def spawn_agent(self, config_path: str, agent_id: str) -> str:
        return await process_impl_spawn.spawn_agent(self, config_path, agent_id)

    def _spawn_process(self, agent_id: str, cmd: list[str], env: dict[str, str]) -> subprocess.Popen[bytes]:
        return process_impl_spawn._spawn_process(self, agent_id, cmd, env)

    def _spawn_platform_kwargs(self) -> _PopenPlatformKwargs:
        return process_impl_spawn._spawn_platform_kwargs(self)

    def _build_preexec_rlimit_fn(self) -> Any | None:
        """Return a preexec function that applies configured worker resource limits."""
        return process_impl_spawn._build_preexec_rlimit_fn(self)

    @staticmethod
    async def _wait_for_process_exit(process: subprocess.Popen[bytes], timeout_s: float) -> None:
        wait_fn = process.wait
        if inspect.iscoroutinefunction(wait_fn):
            await asyncio.wait_for(wait_fn(), timeout=timeout_s)
            return
        loop = asyncio.get_running_loop()
        result = await asyncio.wait_for(loop.run_in_executor(None, wait_fn), timeout=timeout_s)
        if inspect.isawaitable(result):
            await asyncio.wait_for(result, timeout=timeout_s)

    @staticmethod
    def _signal_posix_process_group(pid: int, sig: signal.Signals) -> None:
        # A worker leads its group (start_new_session), also once it is reaped itself.
        os.killpg(pid, sig)

    @staticmethod
    async def _taskkill_process_tree(pid: int) -> None:
        proc = await asyncio.create_subprocess_exec(
            "taskkill",
            "/PID",
            str(pid),
            "/T",
            "/F",
            stdout=asyncio.subprocess.DEVNULL,
            stderr=asyncio.subprocess.DEVNULL,
        )
        await proc.wait()

    async def _stop_process_tree(
        self,
        *,
        agent_id: str,
        process: subprocess.Popen[bytes] | None,
        timeout_s: float = _STOP_TIMEOUT_S,
    ) -> None:
        return await process_impl_spawn._stop_process_tree(
            self,
            agent_id=agent_id,
            process=process,
            timeout_s=timeout_s,
        )

    async def spawn_swarm(
        self,
        config_paths: list[str],
        group_size: int = 5,
        group_delay: float = 60.0,
        name_style: str = "random",
        name_base: str = "",
    ) -> list[str]:
        agent_ids: list[str] = []
        total = len(config_paths)

        self._spawn_name_style = name_style
        self._spawn_name_base = name_base

        # Pre-register all agents as queued.
        async with self.manager._state_lock:
            base_index = self.sync_next_agent_index()
            self._next_agent_index = base_index + total
            # There may be room for the others by the time it is their turn.
            queued = max(self.manager.free_places, 0)
            for i, config in enumerate(config_paths[:queued]):
                agent_id = f"agent_{base_index + i:03d}"
                if agent_id not in self.manager.agents:  # pragma: no branch
                    self.manager.agents[agent_id] = self.manager._agent_status_class(
                        agent_id=agent_id,
                        pid=0,
                        config=config,
                        state="queued",
                    )
        await self.manager.broadcast_status()

        for group_start in range(0, total, group_size):
            group_end = min(group_start + group_size, total)
            group_configs = config_paths[group_start:group_end]

            for i, config in enumerate(group_configs, start=group_start):
                bid = f"agent_{base_index + i:03d}"
                if i < queued and not self._is_queued(self.manager.agents.get(bid)):
                    continue  # somebody else has started or removed it
                try:
                    await self.spawn_agent(config, bid)
                    agent_ids.append(bid)
                except Exception as e:
                    logger.exception("agent_spawn_failed_in_group", agent_id=bid, config=config, error=str(e))
                    await self._launch_failed(bid, e)

            if group_end < total:
                await asyncio.sleep(group_delay)

        logger.info("swarm_spawn_complete", started=len(agent_ids), total=total)
        return agent_ids

    def has_finished(self, agent: AgentStatusBase) -> bool:
        """Whether an agent has finished for good."""
        return agent.state in TERMINAL_STATES and not self.is_coming(agent.agent_id)

    def restart_with(self, agent_id: str, start_again: Callable[[], Coroutine[Any, Any, None]]) -> None:
        """Have *start_again* wait for an agent to end and start it, unless something does already."""
        if agent_id in self._restarting:
            return
        task = asyncio.create_task(start_again())
        self._restarting[agent_id] = task
        self.manager._background_tasks.add(task)

        def over(_task: asyncio.Task[None]) -> None:
            self.manager._background_tasks.discard(task)
            if self._restarting.get(agent_id) is task:
                del self._restarting[agent_id]

        task.add_done_callback(over)

    def cancel_restarts(self, *agent_ids: str) -> None:
        """Have the agents given, or all of them, stay ended that were to be started again."""
        for agent_id in agent_ids or tuple(self._restarting):
            restart = self._restarting.pop(agent_id, None)
            if restart is not None:
                restart.cancel()

    async def kill_agent(self, agent_id: str) -> None:
        logger.info(EVENT_AGENT_KILLED, agent_id=agent_id)
        self.cancel_restarts(agent_id)
        await self._settled(agent_id)
        async with self.manager._state_lock:
            process = self.manager.processes.get(agent_id)

        await self._stop_process_tree(agent_id=agent_id, process=process, timeout_s=_STOP_TIMEOUT_S)

        async with self.manager._state_lock:
            if agent_id in self.manager.agents:
                self.manager.agents[agent_id].state = "stopped"
                self.manager.agents[agent_id].stopped_at = time.time()
            self.manager.processes.pop(agent_id, None)
        self.release_agent_account(agent_id)
        await self.manager.broadcast_status()

    async def end_process(self, agent_id: str) -> None:
        """End what runs under an id, if anything does. The agent stays registered as it is."""
        process = self.manager.processes.pop(agent_id, None)
        if process is not None and process.poll() is None:
            await self._stop_process_tree(agent_id=agent_id, process=process)

    def release_agent_account(self, agent_id: str) -> None:
        pool = self.manager.account_pool
        if pool is None:
            return
        try:
            released = pool.release_by_agent(agent_id=agent_id, cooldown_s=0)
            if released:
                logger.info("manager_released_account", agent_id=agent_id)
        except Exception as e:
            logger.warning("account_release_failed", agent_id=agent_id, error=str(e))

    async def _launch_queued_agent(self, agent_id: str, config: str) -> None:
        try:
            await self.spawn_agent(config, agent_id)
        except Exception as e:
            logger.exception("stale_queued_agent_launch_failed", agent_id=agent_id, error=str(e))
            await self._launch_failed(agent_id, e)

    async def _launch_failed(self, agent_id: str, error: Exception) -> None:
        self._never_started(
            agent_id, state="error", error_message=f"Launch failed: {error}", exit_reason="launch_failed"
        )
        await self.manager.broadcast_status()

    async def close(self) -> None:
        """Start nothing any more, and end every worker."""
        self._closing = True
        self.cancel_restarts()
        await self.cancel_spawn()
        if self._round is not None:
            await asyncio.wait([self._round])
        agent_ids = tuple(self.manager.processes)
        ended = await asyncio.gather(*map(self.kill_agent, agent_ids), return_exceptions=True)
        for agent_id, error in zip(agent_ids, ended, strict=True):
            if error is not None:
                logger.error("failed_to_kill_agent", agent_id=agent_id, error=str(error))

    async def _look_at_all(self) -> None:
        """Look at the whole fleet once."""
        await _handle_exited_processes(self)
        self._spawn_tasks = [t for t in self._spawn_tasks if not t.done()]
        await _handle_heartbeat_timeouts(self)
        _handle_stale_queued(self)
        await _handle_bust_respawn(self)
        await _handle_desired_state(self)

    async def monitor_processes(self) -> None:
        """Monitor agent processes for crashes or completion."""
        _monitor_iter = 0
        while True:
            # Gone through also when the manager stops meanwhile: it takes
            # processes out of the books that it has yet to end.
            self._round = asyncio.create_task(self._look_at_all())
            await asyncio.shield(self._round)
            _monitor_iter += 1
            if _monitor_iter % 360 == 0:  # ~1 hour at 10s interval
                with contextlib.suppress(Exception):
                    _cleanup_old_worker_logs(self)
            await asyncio.sleep(self.manager.health_check_interval)


# Imported at the BOTTOM so ``_PopenPlatformKwargs`` (and ``AgentProcessManager``)
# already exist when ``process_impl_spawn`` imports them back from this module —
# avoids a partial-init circular import. The wrappers above resolve
# ``process_impl_spawn.<fn>`` at call time, so a module-level binding here is fine.
from provide.uterm.manager import process_impl_spawn  # noqa: E402
