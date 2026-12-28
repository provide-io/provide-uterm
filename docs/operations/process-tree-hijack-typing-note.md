# Process Tree, Hijack Parity, and WS Typing Note

This change set hardens three internal areas without changing external HTTP, WS, CLI, or MCP contracts.

## Agent lifecycle

- Worker subprocesses now launch in their own process session/group.
- All manager teardown paths route through one shared stop helper.
- POSIX shutdown sends `SIGTERM` to the process group, waits, then escalates to `SIGKILL`.
- Windows shutdown uses `taskkill /T /F` before waiting for exit. See the [process helper](../../packages/provide-uterm-platform/src/provide/uterm/manager/process_impl_spawn.py).

Operational impact:

- Shutdown targets the process tree. Check separately for descendants that leave the group.
- The heartbeat timeout, bust-respawn, prune, and explicit kill paths now use the same shutdown behavior.

## Hijack REST parity

- FastAPI and Cloudflare now share prompt-id extraction, prompt-regex validation, prompt/snapshot matching, and common hijack snapshot/events response builders.
- The [shared helper](../../packages/provide-uterm-server/src/provide/uterm/server/bridge/rest_helpers.py) limits expected regular expressions to 200 characters. See [Cloudflare differences](../cloudflare-divergence-matrix.md) for backend-specific behavior.

Operational impact:

- Prompt-guard edge cases now behave the same across both backends for overlapping route contracts.
- Response payload field names stay aligned without introducing a shared transport runtime.

## FastAPI WS/control typing

- The FastAPI hijack backend now uses internal `TypedDict` aliases and helper constructors for the main control-frame shapes.
- Worker-originated snapshot, analysis, status, connection lifecycle, and term frames are normalized earlier in the WS path.

Operational impact:

- Static checks catch more frame-shape regressions during refactors.
- Wire format remains unchanged.

## Verification

Follow the [testing guide](../TESTING.md) for manager, bridge and Cloudflare tests.
Exercise process-tree shutdown on each supported operating system. A POSIX
test alone does not establish Windows behavior.
