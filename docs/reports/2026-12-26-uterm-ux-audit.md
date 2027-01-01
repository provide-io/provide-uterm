# uterm · UX audit

**26 December 2026 · 0.5.6 · b37e3f971 · feat/rust-port**

Operator experience across the Python reference CLI, terminal, browser, MCP and developer integrations.

> This historical review describes the December 26 build. Check the [current runtime comparison](../protocol-matrix.md) for server capabilities.

## 01 / The decision

**Make the next keystroke predictable.** Before someone types, they should know where the input goes, who else can act, whether the screen is current, and whether the session is recorded. Today those answers depend on which part of the interface they read. Fix that trust problem first. Then give the CLI the same clarity and personality as the best parts of the terminal.

A concrete example captures the stakes. I opened **View** on a shared shell and found a working input surface. In another run the top of a session said **Live**, the terminal said **Reconnecting in 1s**, and the footer said **Connected**. Each was reporting a different layer. The person at the keyboard needs one answer to “Can I type now?”

**Keep** the quiet dark workspace, named sessions, real xterm rendering, compact status badges, typed browser packages, role policy and recorded snapshots. The successful path is worth protecting. Quick connect → shell → send `/help\r` → recorded replay worked locally. A clean browser consumer fixture also typechecked and built.

### Release priorities

| Order | Outcome | First proof of success |
|---|---|---|
| 1 | Restore the two documented entry paths and mobile control | A new user opens a working terminal, and a phone user can reach Send |
| 2 | Make state honest across React, Lit, CLI and MCP | A 503, socket loss or denied call never reads as success |
| 3 | Make input and recording deliberate | An observer cannot send accidentally, and a recording choice survives the round trip |
| 4 | Make repeat work fast and pleasurable | Instant help, readable color, reliable shortcuts, replay with credible time |
| 5 | Make integration self-checking | Examples run from a clean installation and describe each backend accurately |

### Assessment

**Implementation integrity · Partial.** The application has a recognizable operator vocabulary, useful semantic tokens and a real control plane. The primary weakness is that several UI layers calculate their own meaning of success. Impeccable's app source scan returned an empty array. Rendered checks and interaction probes exposed problems it did not detect.

| Web dimension | Heuristic / 4 | Evidence |
|---|---:|---|
| Accessibility | 2 | Labeled connect fields, but low contrast, unnamed selects and missing page language |
| Performance and resilience | 2 | Successful local build, critical external renderer and no usable blocked-CDN fallback in the probe |
| Theming | 3 | Coherent dark tokens and terminal themes, weak muted hierarchy |
| Responsive design | 1 | Dashboard adapts, operator clips its primary control |
| Implementation integrity | 2 | Reusable session primitives, conflicting state and controls with no visible effect |
| **Total** | **10 / 20** | **Significant work needed.** Expert assessment of tested web states, not a usability-study result |

**22 findings · 3 P0, 12 P1, 6 P2, 1 P3.** P0 blocks the named journey under the stated conditions. P1 risks mistaken action or major friction. P2 imposes repeat effort. P3 improves polish. “Observed” means a local run, “simulated” names an injected condition, and “source” identifies an implementation risk. Proposed commands, timings and copy are design recommendations.

## 02 / First contact and integration

### 01 · P0 · Give the reference server a complete first run

**Observed.** The README starts with `uterm server --config server.toml`. There is no such file at the repository root. From an empty directory the command exited 1 with a 22-line traceback. The sample under scripts uses port 8780, while the README points to 27780. Starting without a config on an explicit loopback port worked. Opening `/app/` without a credential returned HTTP 401 and only `{"detail":"authentication required"}`. A development bearer header unlocked the dashboard.

**Why it matters.** Installation, boot and authentication look like one failure. A user who did everything the page asked still has to read server code.

**Change.** Lead with one supported loopback recipe, the expected ready message and an authenticated browser handoff. Keep production and Docker recipes separate. Resolve the actual URL after binding. If config is missing, show the resolved path and a valid example. Hide the traceback behind a diagnostic option. For browser navigation offer sign-in or a local pairing flow, while API callers keep structured 401 responses. Keep credentials out of links, history and screenshots.

**Acceptance.** A clean install reaches a visible prompt without editing an unknown file or manually injecting HTTP headers. Expired credentials lead back to the original session after sign-in. Never weaken authentication to make the demo work.

**Trace** · `README.md:87–93`, `scripts/uterm-server.example.toml:31–34`, server `server/cli.py:47–74`, `server/dev_idp.py:39–49,119–135`.

### 02 · P0 · Make the FastAPI snippet run as printed

**Observed.** The snippet omits the FastAPI import. After supplying it, TestClient followed `/terminal` → 307 → `/terminal/` → **404**. The same mount served `/terminal/terminal.html` with 200. The helper mounts a static directory with HTML mode, which expects an index file. It does not register a terminal WebSocket.

**Change.** Serve an index or redirect the documented mount to its actual entry file. Provide a complete copyable example including the matching socket endpoint and a local echo. Explain how to supply an existing backend. Preserve asset-relative URLs and allow custom mount prefixes.

**Acceptance.** CI extracts the README example, launches it under both the default and a nested prefix, checks the asset requests and echoes one character. A 200 response alone cannot prove that a terminal is usable.

**Trace** · `README.md:73–84`, server `fastapi_utils.py:263–283`.

### 03 · P2 · Show the integration boundary before the first code block

**Observed + source.** The browser fixture installed 142 packages, typechecked and built in isolation. Its main JS was 391.44 kB, 116.25 kB gzip. That is good evidence for local consumption. The README only explains after the extension example that the packages are private source packages. A developer can reasonably try a registry install first.

**Change.** Put a chooser first. “Run a server” leads to a working shell. “Embed an existing session” leads to the Web Component and socket contract. “Extend the dashboard” leads to React, theme tokens and an auth adapter. “Connect an agent” leads to a verified read-only MCP example. Link the fixture as a starter with exact relative paths, required CSS and expected output. Show a compatibility table per release. Go and Rust document an MCP binary, while C# explicitly excludes it.

**Acceptance.** Each route lists prerequisites, shortest runnable example, success signal and teardown. Run examples from outside the monorepo. Add a browser smoke test for a custom page, failed authorization and a themed terminal.

**Trace** · `README.md:95–133`, `tests/fixtures/browser-consumer/package.json:5–18`, `packages/provide-uterm-{go,rust,csharp}/README.md` at 66, 235 and 48 respectively.

## 03 / CLI, truecolor and terminal feel

### 04 · P2 · Make the first command teach the product

**Observed.** Bare `uterm` and `uterm --version` both exited 2 saying COMMAND was required. Help described a BBS/telnet proxy, then listed eight commands including server and audit. One local 80-column PTY sample took 1.59 s for help. Proxy, watch and share help took 1.18, 1.47 and 1.17 s. These are individual launches, not a benchmark.

**Change.** On an interactive terminal present a concise action menu grouped by goal. Preserve script exit semantics. Add a fast, import-light version path. Defer connector and server imports until dispatch. Print commands people can paste with their existing flags. Keep the first screen useful at 80×24.

```text
uterm  0.5.6                     Share and operate terminal sessions

Start locally     uterm server --host 127.0.0.1 --port 8780
Share a session   uterm share --help
Bridge a host     uterm proxy --help       uterm listen --help
Inspect traffic   uterm inspect --help     uterm watch --help
Check a log       uterm audit --help

Agent access      uterm-mcp --help
```

**Acceptance.** Help and version work without a server or network. Collect 20 cold and warm samples on a named machine. Target warm median under 250 ms. At 60 columns move descriptions below commands. Errors go to stderr, examples stay copyable.

**Trace** · server `cli/__init__.py:269–280,466` and measured PTY output.

### 05 · P2 · Carry truecolor into the CLI without changing terminal data

**Observed.** The capability machinery is a strength. With `TERM=xterm-256color` and `COLORTERM=truecolor`, help for root, proxy, watch and share emitted zero escape bytes in a PTY. This says nothing against terminal fidelity. Direct calls to the gateway negotiator and color transformer produced the following.

| Input or mode | Observed result |
|---|---|
| xterm-256color + truecolor, or xterm-direct | passthrough |
| xterm-256color alone | 256 |
| vt100 or dumb | 16 |
| RGB 41,177,211 in passthrough | `38;2;41;177;211` preserved |
| Same foreground in 256 / 16 | `38;5;74` / `36` |

**Change.** Give the CLI its own presentation policy. Keep `listen --color-mode` scoped to the forwarded stream. For CLI chrome offer a global `--color auto|always|never`. In auto mode honor NO_COLOR, dumb terminals and redirected output independently for stdout and stderr. Keep machine output and MCP stdout free of decoration. Do not strip or recolor the user's remote session. Prefer default foreground for most text and adapt accents to light and dark backgrounds.

| Semantic role | Dark terminal starting point | Fallback | Visible cue |
|---|---|---|---|
| Command or action | `#70C7FF` | cyan | verb and pasteable command |
| Ready | `#56D6A1` | green | Ready + target |
| Waiting | `#F3C969` | yellow | Retrying + time |
| Failed | `#FF8585` | red | Failed + remedy |
| Context | terminal default | default | indentation and labels |

**Acceptance.** Snapshot truecolor, 256, 16, plain, light and dark variants. Test wide characters, combining marks, narrow wraps, resets and split escape sequences. Assert the same session bytes before and after changing CLI presentation. Include an opt-in color diagnostic showing detected capability, selected mode and reason. The swatches above are proposals for dark surfaces only.

**Trace** · core `colors/mode.py:13–30`, server `gateway/_iac_negotiate.py:75–98`, `gateway/_gateway.py:509–516,586–594`, `cli/__init__.py:350–353`.

### 06 · P1 · Announce a share only when the bridge is ready

**Source.** Share prints View and Control URLs together and says “Connected” before PTY startup and the bridge call. A link can be copied before a failed start. Two similar lines make it easy to share the wrong authority. Separately, an observed server startup printed an internal `_schema_error` alongside the process-local durability warning, obscuring an important limitation.

**Change.** Describe actual transitions. Reserve link → start terminal → connect bridge → ready. Lead with the audience-safe link. Require deliberate reveal for control in interactive mode and provide a documented compatible machine format. Show expiry when known, the stop gesture and an explicit failure if the bridge never connects. Retain meaningful durability warnings in plain language and log diagnostic fields separately.

**Acceptance.** With a failing PTY or refused bridge, no “Connected” appears. A successful share makes authority, expiry and stop obvious. Test redirected output and Ctrl+C cleanup.

**Trace** · server `cli/share.py:209–231`, `server/app/factory_components.py:94`.

### 07 · P2 · Make watch controls visibly change the view

**Observed + source.** In a Textual 80×24 test, L cycled horizontal, vertical and modal state. The table remained at (0,1) sized 80×10 and the detail pane at (0,11) sized 80×11 in all three empty layouts. F selected GET without exposing that filter in the status line. A failed socket showed “Disconnected” without a reason. Modal selection has separate behavior.

**Change.** Implement actual split geometry, or drop redundant modes. Show “GET · 0 matching / 12 total” and a clear-filter key. On disconnect keep the last data visibly stale and present retry plus a short reason. Use the same language in web Inspect.

**Acceptance.** At 80×24 and 120×36, layout changes are discernible before selecting a row, filtering preserves selection by request ID, and reconnect does not silently duplicate entries.

**Trace** · server `cli/_watch_app.py:161–171,193–225,276–315`.

## 04 / Web workspace

### 08 · P0 · Put the terminal first on phones

**Observed.** At 390×844, the operator sidebar occupied roughly the first 615 px, including the header. Shared and Exclusive extended beyond the viewport, session values disappeared to the right, and Send started at y=980.5 with external assets available. A second run measured an inner grid of 481×1027 inside a 390×800 region with hidden overflow. The dashboard itself adapted well. Checking only document width would miss this failure.

![Operator at 390×844 with clipped controls and only a sliver of the terminal visible](../images/ux-audit-phone.png)

**Change.** On narrow screens keep a compact header, a full-width terminal and an accessible input row. Put session facts, mode changes and restart in a labeled sheet. Use a shrinkable grid track and minimum inline size zero on nested children. Refit on visual viewport changes. Retain scrollback and focus when the keyboard opens. Make touch actions comfortably sized.

**Acceptance.** At 320, 390, 768 and 1024 CSS px, with zoom and a virtual keyboard, a user can see the active target, type, send, dismiss the keyboard and return from settings. Check inner scroll containers and real touch. No horizontal panning to identify the input owner.

**Trace** · app `components/operator/OperatorPage.module.css:1–27,60–80`, `styles/tokens.css:59–62`.

### 09 · P1 · Stop equating missing data with health

**Simulated.** I returned a 503 for the initial sessions request. The dashboard displayed “All systems healthy”, “Error: 503”, four zero metrics and “No sessions found.” The health calculation uses the absence of session errors, even if there are no trustworthy results.

![Dashboard with a simulated 503 alongside a healthy badge and zero counts](../images/ux-audit-unavailable.png)

**Change.** Distinguish loading, confirmed empty, no filter results, current, stale and unavailable. Use “Couldn’t load sessions · Retry” with unknown counts on initial failure. Keep last-known rows and a timestamp on refresh failure. Limit claims to what was measured, for example “3 live · No reported session errors”.

**Acceptance.** Test first load, empty success, filtered zero, delayed response, 503 and recovery. Only a successful empty response shows a create action. Refresh must preserve the filter, focus and last-known context.

**Trace** · app `components/dashboard/DashboardPage.tsx:21–30,53–75`, `stores/dashboardStore.ts:20–37`.

### 10 · P1 · Separate runtime, connection and input readiness

**Observed.** On a reconnecting session the header showed Live, the terminal showed Reconnecting and the footer showed Connected. The host sets mounted during setup. Two footers treat that flag as connection truth. The runtime can be live even when this browser has no usable link.

![Session showing live runtime, reconnecting terminal and connected footer simultaneously](../images/ux-audit-reconnecting.png)

**Change.** Publish transport events from the terminal element to a single store. Keep process state, socket state, rendering readiness and input permission separate. Show one primary status at the point of input. Example copy follows.

```text
Provide Shell    Runtime live    Reconnecting in 2s    Input paused
Provide Shell    Connected       Shared input          Recording off
```

Preserve unsent drafts and explain whether the last input was acknowledged. Never automatically resend keystrokes after an uncertain delivery. Use a restrained live region for meaningful transitions, without announcing every retry tick.

**Acceptance.** Drop the socket while mounted. A reconnect state replaces every connection success claim, the last screen is marked stale and sending requires restored authority. Transition to Ready only after initial screen and permission state are known.

**Trace** · app `components/widgets/HijackHost.tsx:40–43`, `components/session/SessionPage.tsx:29–54`, `components/operator/OperatorPage.tsx:70–94`.

### 11 · P1 · Make View an explicit promise

**Observed + source.** In an authorized development session, tapping View opened a page with an enabled Send field. The session element forwards keyboard data in open mode or while the user holds control. In a separate shared shell I sent a help command from the same session surface. This is a mismatch between wording and behavior for someone who can write. It does not establish a permission bypass.

**Change.** Either make View an observation surface until “Enable input” is chosen, or label the interactive path “Open terminal” and offer a separate read-only path. Keep permissions server-enforced. Display “Watching”, “Shared input”, “You control · 54s left” or “Alex controls · Request access” next to the cursor. Use “Exclusive control” in user-facing copy and keep existing hijack identifiers for compatibility.

**Acceptance.** Test viewer, operator and admin across open, exclusive, expired lease and reconnect. In a deliberately read-only surface, typing, paste and mobile Send must produce zero outbound input. Announce ownership changes and return focus predictably.

**Trace** · app `components/dashboard/SessionRow.tsx:51–53`, frontend `session-element.ts:599–611`, app `components/operator/ModeToggle.tsx:14–34`.

### 12 · P1 · Respect recording and reconnection choices

**Observed + source.** Record session was checked by default. Unchecking omits the field. The quick-connect server only propagates a truthy value, so an unchecked choice can inherit a server-wide recording default of true. The stock default is false. Auto-reconnect sends `auto_start`, but the route always sets it true. Starting a session and retrying a lost transport are different operations.

**Change.** Send explicit recording intent through both layers. If policy requires recording, show “Recording required by workspace” and lock the control. Otherwise show the resolved state before connection and on the live terminal. Describe scope, retention and audience where known. Bind Auto-reconnect to an actual retry policy or remove the checkbox. Distinguish reconnecting a socket from restarting a process.

**Acceptance.** Exercise checked and unchecked against server defaults on and off, plus a mandatory policy. Confirm the actual recording artifact matches the displayed decision. Verify a dropped connection with retry both enabled and disabled.

**Trace** · app `components/connect/ConnectForm.tsx:23–24,56–57,111–118`, server `server/routes/tunnels.py:75–101`, `server/runtime.py:184–187`, `server/config_schema.py:261`.

### 13 · P1 · Protect disruptive actions and surface failures

**Source.** Restart appears beside View as a similarly sized dashboard button. Both dashboard and operator handlers invoke restart directly. The operator path reloads on fulfillment without a local rejection handler. Clear runtime also gives little indication of scope. On a narrow screen Restart gets more space than the terminal's Send action.

**Change.** Group destructive actions under Session actions. For a live shared session, name the session and explain the actual interruption in a confirmation. Default focus to Cancel and restore it after dismissal. Give immediate pending feedback, suppress duplicate calls and show inline recovery if denied. Make reversible routine actions fast.

**Acceptance.** Tab and Enter on View never restart anything. Double submission produces a single request. A simulated failure keeps the screen, shows a remedy and permits retry. Confirm the wording against real backend semantics before shipping.

**Trace** · app `components/dashboard/SessionRow.tsx:51–61`, `components/operator/OperatorSidebar.tsx:43,62–68`, `stores/dashboardStore.ts:38–45`.

### 14 · P1 · Reject ambiguous destinations and explain errors

**Simulated.** On SSH, entering `22abc` produced a request for port 22. The test intercepted it before any network connection. A synthetic 422 with a detail string rendered as just “422”. Host-required validation did work. Port uses partial numeric parsing with fallback and the common API adapter drops error detail.

**Change.** Validate the entire port as 1–65535. Use a numeric keyboard, explicit transport default and clear invalid state. Associate error text with the field and move focus to the first issue. Map recognized server errors to useful copy, retain a safe diagnostic ID, and never echo credentials. Save the actual resolved port in recents. If local storage is unavailable after a successful connection, still navigate to the created session.

**Acceptance.** Reject 0, 65536, decimals and trailing text without a request. Preserve a deliberate custom port when switching transport. Distinguish validation, authentication, authorization, capacity and connectivity failures. Denied local storage cannot cause a duplicate connection.

**Trace** · app `components/connect/ConnectForm.tsx:31–66,89–106`, `components/connect/ConnectPage.tsx:23–40`, `api/client.ts:23`.

### 15 · P2 · Advertise shortcuts where they work

**Observed.** Quick connect lists Esc, Ctrl+comma, Ctrl+M and Ctrl+K. After an empty submission, those keys left the active button and visible page text unchanged. The page had no terminal to focus. The same keystrokes may have legitimate remote or browser meanings.

**Change.** Replace that panel with useful context for the selected transport. For shell explain where it runs. For SSH explain how to enter a host and when authentication happens. Generate contextual key hints from registered actions. Reserve terminal input for the remote application, and provide a discoverable local escape mechanism.

**Acceptance.** Every displayed shortcut has an automated focus or state test on the surface advertising it. Test macOS and non-Mac modifiers, browser-reserved combinations, keyboard-only use and terminal passthrough.

**Trace** · app `components/connect/ConnectPage.tsx:71–77`, `components/connect/ConnectForm.tsx:37–45`.

### 16 · P1 · Make labels legible and controls identifiable

**Observed.** axe-core 4.14.1 reported 16 contrast nodes, six missing page-language instances and four unnamed selects across six desktop route scans. These are node occurrences, not 26 independent defects. Tertiary text was 2.23:1 on the main background and 2.09:1 on the sidebar. Replay exposed symbolic navigation and three unnamed selects. The active input-mode button is styled visually without a corresponding pressed state.

| Route | Contrast nodes | Unnamed selects | Missing language |
|---|---:|---:|---:|
| Dashboard | 1 | 0 | 1 |
| Quick connect | 2 | 0 | 1 |
| Operator | 6 | 0 | 1 |
| Session | 0 | 0 | 1 |
| Replay | 5 | 3 | 1 |
| Inspect | 2 | 1 | 1 |

**Change.** Promote essential muted text toward the existing secondary token. Reserve low-contrast tones for decoration. Set document language at the server template. Name speed, event type, event count and HTTP method. Give replay buttons action names, expose selected mode and keep a distinct focus outline. Label filters beyond placeholder text. Use glyphs plus text for state. Keep activity cues useful with reduced motion.

**Acceptance.** Reach 4.5:1 for ordinary text across supported surfaces, with a separate non-text control review. Re-run the same scans plus keyboard, screen reader, zoom and forced-color checks. Aim for 44 px touch hit areas on common mobile actions. The measured 27 px row actions are a comfort concern, not automatically a standards violation.

**Trace** · app `styles/tokens.css:10–24`, `components/replay/PlaybackControls.tsx:19–57`, `components/inspect/InspectToolbar.tsx`, `components/common/FilterInput.tsx:11–20`, server `server/ui.py:162`.

### 17 · P1 · Make replay time credible

**Observed.** Quick connect created a recorded shell. After the help command, event 9 showed **499535:55:43**. Raw entries 1 and 9 were 1798329340.1929789 and 1798329343.570296 seconds. The correct elapsed time was **00:03.377**. The detail formatter treats epoch seconds as duration, while the canvas uses a difference. Playback also caps long gaps at two seconds before speed adjustment.

![Recorded replay with epoch seconds displayed as a huge duration](../images/ux-audit-replay.png)

**Change.** Show elapsed time from a stable recording origin. Offer wall-clock time with timezone as secondary detail. Keep the origin fixed when filtering or paging. Label compressed playback “Skip idle” and offer real-time playback. On an empty recording, tell the user whether capture was off, there are no matching events, or the recording is unavailable. Disable meaningless transport controls.

**Acceptance.** The recorded fixture reads +3.377s at event 9. Verify missing timestamps, hour boundaries, long gaps, speed changes and filtering. A copied event link should reopen the same event, independent of list position.

**Trace** · app `components/replay/EventDetail.tsx:21,58–65`, `components/replay/TimelineCanvas.tsx:81–89`, `stores/replayStore.ts:55–64`.

### 18 · P1 · Make interception acknowledge the operator

**Source.** Inspect toggles local state before sending. A closed WebSocket makes sendJson return silently. The request handler then resolves an intercept locally. The socket supports incoming state synchronization, but a local action can look complete before delivery. Empty Inspect says to select a request when no request exists.

**Change.** Distinguish requested, acknowledged, failed and unknown outcomes. Disable mutation while disconnected. Keep the paused request visible until an outcome is known and reconcile after reconnect. Do not retry Forward or Drop blindly. On an empty list show the tunnel identity, capture status and a first-traffic instruction. When filtering, show matched and total requests.

**Acceptance.** Simulate a closed socket before click and a disconnect after send. Neither can falsely clear the request. Test delayed acknowledgment, duplicate replies and reconnect with pending edits.

**Trace** · app `components/inspect/InspectPage.tsx:51–73`, `components/inspect/useInspectWs.ts:17–37`.

### 19 · P1 · Let renderer failures explain themselves

**Simulated.** With external requests blocked, a local session showed status and input controls around a blank surface. The probe found zero xterm elements. With normal asset access it found one and rendered shell output. In that run decoded xterm JS was 488,663 bytes and app JS was 345,072 bytes. These are decoded resource sizes, not wire cost or a speed benchmark.

**Change.** Offer a same-origin asset bundle for restricted deployments. Retain integrity protections for external delivery. Detect missing terminal constructors and fit failures, explain the unavailable dependency, allow retry and withhold input until the user has a trustworthy screen. Treat a font failure separately. Measure navigation to first usable prompt under cold, cached, constrained and offline conditions before changing bundle strategy.

**Acceptance.** Block only the renderer and expect a visible recovery surface. Block only fonts and expect a usable fallback. Verify refit after fonts settle and after resize, including wide glyphs and cursor placement.

**Trace** · frontend `session-element.ts:528`, server `server/config_schema.py:28–29`, `server/ui.py:140–164`.

## 05 / MCP and agent experience

### 20 · P1 · Give agents a reliable failure signal

**Observed.** The README's bare `uterm-mcp` exited 2 because `--url` is mandatory. Using the correct URL allowed stdio initialization and discovery of 28 tools. An unauthenticated `session_list` received HTTP 401, but the MCP result had `isError=false` with the following text payload.

```json
{"success": false, "detail": "authentication required"}
```

With an authorization header supplied by a local wrapper reading the development token, the same call returned HTTP 200, `isError=false`, `success=true` and the expected session. Tool discovery alone therefore proves very little about agent readiness.

**Why it matters.** A host that checks the MCP error flag may continue as though the lookup succeeded. A model reading only the text must infer whether to retry, request access or stop. Both behaviors add unnecessary tool calls and make subsequent actions hard to trust.

**Change.** Lead with a verified read-only recipe. Show the distinction between the local MCP caller role and server authentication. Add a supported credential file or provider so examples do not put a bearer secret in process arguments. Keep diagnostics off protocol stdout. Map operation failure to a tool error and retain the existing payload fields for compatibility. Add machine-readable code, retryability and a next step. Example proposed result payload follows.

```json
{
  "success": false,
  "code": "AUTH_REQUIRED",
  "detail": "The server needs a credential.",
  "retryable": false,
  "next_action": "Connect a credential, then run session_list again."
}
```

**Acceptance.** Test a real stdio client for missing URL, unreachable server, 401, 403, 429, expired lease and successful empty results. Verify that tool status and structured content agree. A denied call never suggests granting admin as a generic fix.

**Trace** · `README.md:223–231`, client `ai/cli.py:25–60`, `ai/server_tools_session.py:55–58`, `client/mcp_tools.py:22–26`.

### 21 · P2 · Design discovery around intent and authority

**Observed + source.** All 28 tools had descriptions and output schemas in the local SDK. None supplied tool annotations. The stdio caller defaults to operator. The policy permits viewers to read, while takeover, session creation and broadcast require admin. The vocabulary changes across session IDs, worker IDs, hijack IDs and user-facing “Exclusive”. The schema is useful, but the caller still needs to infer ordering and authority.

**Change.** Offer task recipes before the tool inventory. Derive role and effect hints from the existing policy table. Add accurate read-only, destructive and idempotency annotations where supported. Keep policy enforcement server-side. Include the appropriate next identifier in structured results, with lease expiry and current owner when authorized. Default routine screen reading to a bounded, useful view with explicit truncation and a path to raw data.

| Intent | Recommended sequence | Decision to expose |
|---|---|---|
| Observe | server_health → session_list → session_status → session_read | Identity, fresh screen, input mode and permitted actions |
| Follow changes | session_watch or session_subscribe | Timeout, cursor, event count and gaps |
| Take exclusive control | resolve worker → hijack_begin → read → step → release | Authority, expiry, heartbeat for long tasks, cleanup even on failure |
| Broadcast | review resolved targets → confirm scope → fanout_send | Per-target results and partial failure, no blind duplicate sends |

The review and confirmation steps are proposed caller behavior. Do not advertise a new dry-run tool until one exists. Read-only discovery should stay cheap, and user-facing explanations should translate protocol terms without renaming existing tool IDs.

**Acceptance.** Contract-test all 28 descriptions, input/output schemas and policy hints against the role table. Simulate a viewer, operator and admin. An agent can identify the allowed next step without trial mutations, can stop on lost ownership and can explain partial outcomes.

**Trace** · client `ai/policy.py:48–95`, `ai/server_tools_hijack.py:54–77`, `ai/server_tools_session.py:72–100`, `ai/cli.py:36–47`.

## 06 / What makes it joyful

### 22 · P3 · Give users small moments of certainty

**Design judgment.** The most distinctive material is already present in the terminal. The near-black canvas, shared prompt, session names, live presence and replay make a strong product identity. Repeated generic labels and status lines currently compete with it. On the one-session mobile dashboard, four summary tiles push the useful row roughly halfway down the screen. Operators who open the same shell all day benefit more from an immediately recognizable target than another metric.

**Change.** Use a compact summary for a small fleet and expand counts into actionable filters for larger fleets. Reserve monospace for commands, identifiers, measured values and the terminal. Use a readable sans for decisions. Keep an active session's name, input state and recording state anchored across surfaces. Let people choose Code, CRT, BBS/DOS or Glass where supported. Keep effects optional and keep the cursor, selection and focused control legible.

| Moment | Proposed response | Value |
|---|---|---|
| First successful connection | Prompt receives focus once ready. “Connected to staging · Shared input” | Confirms destination without hiding the terminal |
| Copy a view link | Inline “View link copied” with expiry if available | Confirms the correct permission was shared |
| Control changes hands | “Sam has control · You’re watching” near input | Removes the fear of typing into someone else’s session |
| Return from a drop | “Reconnected · Draft preserved” only if true | Avoids repeating a command that may have run |
| Find a replay event | “+00:03.377 · Input · Copy event link” | Turns a demonstration into a precise handoff |

Use short, interruptible transitions on control changes only. Avoid full-screen celebrations, persistent glow and moving terminal geometry. Under reduced motion, update the same text immediately. Keep transient confirmations out of the terminal byte stream.

**Acceptance.** Run first-time and repeat tasks with operators. Ask them to point to the target, permission, recording status and recovery action without opening help. Track wrong-target sends, unintended permission changes, extra navigation and time to resume. A fast flow that produces accidental input fails.

**Trace** · app `components/dashboard/DashboardPage.tsx:64–75`, frontend `terminal-themes.ts:60–67` and observed phone layout.

## 07 / Delivery plan

### One state model, several presentations

Use a small shared vocabulary in design, API adapters, tests and help text. Avoid conflating independent axes in one flag. A session can be running while a particular client is disconnected. A user can be connected while deliberately watching. A successful HTTP request can still describe a failed operation.

| Fact | Who knows it | How to display it |
|---|---|---|
| Runtime | Session service | Starting, running, stopped, failed or unknown |
| Link | Local transport | Connecting, synced, reconnecting or offline |
| Screen | Renderer and snapshot | Ready, stale or unavailable |
| Input | Effective role, mode and lease, plus local view intent | Watching, shared, exclusive owner, owned by another or paused |
| Recording | Effective server policy and recorder | On, off, mandatory or unknown |
| Mutation | Operation result | Pending, confirmed, rejected or delivery unknown |

Treat **unknown** as a real state. Only say “Ready to type” when the renderer, transport, role and user intent agree. For longer operations show a plain-text progress state, preserve context and expose a safe cancellation path. Use consistent nouns across terminal help, UI and agent descriptions.

### Recommended work sequence

| Work package | Findings | Primary owner | Exit gate |
|---|---|---|---|
| First success | 01, 02, 20 | Server, docs and MCP | Clean browser, embed and agent examples run end to end |
| Operator trust | 08–14, 18, 19 | App, components and server | Mobile interaction, loss of socket, denied actions and recording policy verified |
| Accurate review | 16, 17 | Design system and replay | Screenshot comparisons, named controls and timestamp fixtures pass |
| Daily velocity | 04–07, 15 | CLI and app | Help, color, shortcuts, watch and share transitions verified |
| Scale the experience | 03, 21, 22 | Developer experience and design | Published compatibility recipes and observed task trials |

### Proposed release measures

These are targets for validation, not current user metrics. Start with a small moderated round covering a first-time developer, on-call operator, collaborator using a phone, keyboard or screen-reader user and agent integrator. Repeat after changes. Collect timings and outcomes without recording typed commands, credentials or terminal contents.

- **First success** — At least four of five first-time participants reach a usable local prompt in under two minutes using only the guide. Measure separately from dependency download time.
- **Control** — Zero unintended sends, restarts or control transfers in scripted role-change and disconnect scenarios. Check every supported input path.
- **Recovery** — Users can tell whether a command ran or its delivery is unknown. No automatic duplicate sends after a dropped acknowledgment.
- **Accessibility** — No unresolved contrast, select-name or language findings in the six-route fixture. Complete the primary path by keyboard and a manual assistive-technology pass.
- **Automation** — Every tested tool failure agrees across transport-facing error signal and application payload. Every advertised integration example has a runnable smoke test.
- **Responsiveness** — Measure time from navigation to usable prompt, input-to-local-feedback and input-to-remote-echo separately. Record p50 and p95 by network profile. Never make a slow remote command look fast by inventing a local echo.

## 08 / Evidence and limits

### Reproduction notes

1. **CLI** — Run from an empty temporary directory in an 80-column PTY with `TERM=xterm-256color` and `COLORTERM=truecolor`. Compare root help, version, no arguments, proxy, share, watch, the missing config command and bare MCP. Count escape bytes and capture exit status. Exercise `derive_colormode` and `apply_color_mode` independently of the CLI. In Textual's test harness select L twice and F with no traffic.
2. **Reference host** — Use an isolated working directory. For future runs set `UTERM_DEV_TOKEN_PATH` to a private temporary file before starting the host to avoid replacing a previous local token. Run `uterm server --host 127.0.0.1 --port 38761` on a free loopback port. Compare unauthenticated navigation with a same-origin development bearer header. The audit used the default development token path. Stop the server after the exercise.
3. **Browser** — Use a fresh Chrome context. Check dashboard, connect, operator, session, replay and inspect at 1366×850 and 390×844. Follow View, submit an empty host, try shortcuts, inspect clipping and repeat operator with external resources available. Independently intercept the sessions request with 503, a malformed-port submission with 422, and block external resources. A simulated failure is not evidence of a production outage.
4. **Replay** — In a disposable instance use Quick connect → shell, retain recording, send the built-in help command and open replay for the returned ID. Compare the first and selected raw timestamps with the visible label.
5. **MCP** — Initialize the local stdio process with the loopback URL. List tools and call session_list once without credentials and again with the local bearer configured. Compare status, payload and required role. Do not use live production targets.
6. **Integration** — Instantiate FastAPI, call mount_terminal_ui and follow redirects with TestClient. In a fresh copy of the browser-consumer fixture with local packages available, run `npm ci --ignore-scripts --install-links`, `npm run typecheck`, then `npm run build`.

### Scope and confidence

This is a cross-surface expert audit of the checked-out version and its locally served assets. The review used project code, actual CLI processes, a local FastAPI server, browser screenshots, synthetic touch and keyboard input, axe-core 4.14.1, a Textual test pilot, the Python MCP client and build fixtures. No user interviews or production telemetry were available. The implementation risks identified by source inspection need runtime regression tests.

The mobile observations use viewport emulation, not a physical phone. Safari, Firefox, assistive technology, large fleets, real multi-user lease races, live third-party SSH or telnet targets, WAN disconnects, production identity providers, end-to-end intercepted traffic and GUI control were not exercised. Backend comparisons outside the Python reference are documentation checks. The direct color checks do not certify every transport, theme or terminal emulator. The review does not certify accessibility or security compliance.

**Source key** · app = `packages/provide-uterm-app/src/`, frontend = `packages/provide-uterm-frontend/src/`, server = `packages/provide-uterm-server/src/provide/uterm/`, client = `packages/provide-uterm-client/src/provide/uterm/`, core = `src/provide/uterm/`. Line references target the audited revision. All screenshots use local development sessions and synthetic examples.
