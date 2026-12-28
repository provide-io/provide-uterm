# ARD: The Broadcast Window a Connecting Browser Cannot See

## Status

Accepted for Python, Go and C#. The later amendments cover roster and snapshot
delivery, including TypeScript work. See the [startup tests](../../packages/provide-uterm-server/tests/bridge/hub/test_startup_broadcast_window.py)
and [resume tests](../../packages/provide-uterm-server/tests/bridge/test_ws_resume.py).

## Problem

A browser registers, receives its startup frames, and only then starts
receiving broadcasts. All three ports do this deliberately:

| port | mechanism |
|---|---|
| Python | `register_browser(..., defer_broadcast=True)` adds the socket to `hub._startup_pending_browsers`; `activate_browser_broadcasts` discards it |
| Go | `RegisterBrowser(bg, workerID, bc, role, true)` |
| C# | `RegisterBrowser(..., deferBroadcast: true)` then `ActivateBrowserBroadcasts(workerId, conn)` |

The deferral exists for ordering: `hello`, `hijack_state` and `presence_sync`
must reach the browser before anything else does.

The frames broadcast during that window are **dropped, not queued**. The
reference filters the socket out of the recipient list and moves on:

```python
# bridge/hub/router_broadcast.py:196
(ws, role) for ws, role in st.browsers.items() if ws not in hub._startup_pending_browsers
```

Nothing replays them. For terminal output that is harmless and probably why it
was written this way — the `hello` carries `initial_snapshot`, so a missed
`term` frame is superseded by the screen the browser is handed on arrival.

The HTTP/inspect channel rides the same broadcast path and has no equivalent.
There is no snapshot of past requests, and the store appends unconditionally:

```ts
// stores/inspectStore.ts:68
addRequest: (req) => set((s) => ({ exchanges: [...s.exchanges, { id: req.id, ... }] })),
```

No dedupe by id, no reconciliation against server state. A request that is
broadcast while the browser is still in its startup window is not late — it is
gone, and the inspect list is silently missing a row for the rest of the
session.

## Evidence

`multi-backend-playwright` is the only place this has surfaced, and it
surfaced as flakiness rather than as a bug:

| run | python | go | csharp |
|---|---|---|---|
| `8cb769af` | pass | pass | **fail** |
| `ac96e3e6` | pass | pass | pass |
| `aa246c74` | pass | pass | **fail** |

Two different tests failed on the two red runs, both in
`test_inspect_e2e.py`, and the second names the mechanism exactly:

```
AssertionError: Locator expected to be visible
Error: element(s) not found
```

The row never arrives. Not late, not covered, not unclickable — absent.

Both tests send their request immediately after asserting the UI shows
"Connected". That string is a client-side state: the browser's socket is open.
It says nothing about whether the server has finished the startup sequence and
activated broadcasts for that socket. The tests are asserting a guarantee the
system does not make.

Only C# fails, but C# is not where the defect is. All three ports drop; C#'s
pre-activation sequence is the longest (three awaited sends plus the DeckMux
connect), so its window is the widest and it is the one that loses the race on
a contended runner. Python and Go have the same hole and have not yet fallen
in it.

Not reproducible locally against a real C# server (5 passed, 18s against CI's
22s), which is what a window that only opens under contention looks like.

## Options

1. **Buffer and flush.** Queue frames per socket during the window, send them
   in order on activation. Preserves the ordering guarantee the deferral
   exists for, loses nothing, and fixes all three ports at the source. Costs a
   per-socket queue on a hot path, needs a bound so a browser that never
   activates cannot grow it without limit, and lands in three ports plus the
   conformance corpus.
2. **Narrow the window.** Activate broadcasts earlier in the sequence. Cheaper,
   but it trades one ordering guarantee for another and leaves the hole open —
   a smaller window is still a window.
3. **Make the test tolerate it.** Rejected. The obvious form — re-send until
   the row appears — produces duplicate rows, because `addRequest` does not
   dedupe, and the duplicate then trips Playwright's strict mode on the very
   locators the test asserts with. There is also no observable signal for
   "broadcasts are now active" to wait on, which is the same missing guarantee
   from the other side.

## Decision

Option 1, reference first, then Go and C#.

Frames the startup sequence does not already carry — decided by
`_survives_startup_window` / `survivesStartupWindow` / `SurvivesStartupWindow`,
which today means the http channel — are held per socket and delivered on
activation in arrival order. Terminal output is still dropped, deliberately:
`initial_snapshot` covers it and replaying would print the screen twice.

Three properties the implementations share, each chosen against an
alternative that looked simpler:

- **The socket stays pending until its queue drains.** Releasing it first and
  then flushing would let a frame broadcast mid-flush overtake the ones
  already waiting, which reorders the very list this exists to keep intact.
- **The queue refuses at its cap rather than evicting.** Dropping the newest
  loses the tail of a session; dropping the oldest loses its beginning *and*
  renumbers everything the user already saw.
- **A socket whose flush fails is left pending.** Pending means the broadcast
  path skips it, which is the right resting state for a connection that just
  failed a write; the disconnect handler clears both. Releasing it would send
  every subsequent broadcast into a dead socket.

The defensive guard in activate — a browser that disconnected mid-startup is
left pending on purpose — is preserved verbatim in all three.

C# also had to change shape: `ActivateBrowserBroadcasts` became
`ActivateBrowserBroadcastsAsync`, because delivering a backlog is I/O and
doing it under `SharedLock` would hold the hub's lock across a socket write.

Each port carries a mirrored regression suite (seven cases) that goes red on
its own pre-fix code — Python 4 of 7, Go and C# 3 of 7, the difference being
that the backlog-cleanup cases pass trivially when there is no backlog to
clean. A live conformance scenario driving a real browser into the window was
considered and not written: the per-port suites pin the same behaviour at the
hub boundary, where the defect actually lives, without a socket-level harness
whose own timing would be the thing under test.

*This decision was changed: see the amendment of 2026-12-25 at the end.*

## Consequences

- A dropped inspect row is invisible: nothing logs it, nothing retries it, and
  the UI cannot tell a session with no requests from one whose requests it
  missed.
- The terminal path is unaffected, because `initial_snapshot` already covers
  it and the fix deliberately keeps dropping `term` rather than start
  double-delivering screen state.
- The rule is one predicate per port rather than a frame-type allowlist, so a
  future channel that is also append-only — anything the browser accumulates
  rather than replaces — is one line to include, and the reasoning for why it
  belongs is written down next to it.
- `multi-backend-playwright (csharp)` should stop flaking. If it does not, the
  remaining cause is not this: the row now survives the window by
  construction, and the per-port suites would have to be wrong together.

## Amendment (2026-09-02): the roster is append-only too

The original rule was "the http channel", on the reasoning that presence is
"sent to the browser directly during startup". That reasoning does not hold,
and this is the case the Decision above anticipated — a second thing the
browser accumulates rather than replaces.

The startup sequence does send each browser a `presence_sync`. But DeckMux
computes it at **that browser's own join**, so it cannot carry a user who
arrives while the browser is still starting up: `OnBrowserConnect` broadcasts
the new roster through the same `hub.Broadcast` that skips pending sockets.
A browser connecting while another is mid-handshake stays invisible to it
until some later presence event happens to correct the list.

`presence_leave` is the same story in reverse and worse for being a delta: a
dropped leave keeps a ghost user in the roster with nothing to reconcile it
against, exactly like the dropped inspect row.

### Evidence

`go-quality` failed on `TestDeckPresenceBroadcastSecondBrowser`, whose b1 uses
its own `presence_sync` as proof of readiness — but `ws_browser.go` sends that
sync *before* `ActivateBrowserBroadcasts`, so b1 can still be pending when b2
joins:

```
--- FAIL: TestDeckPresenceBroadcastSecondBrowser (5.00s)
    deck_test.go:65: timed out waiting for frame "presence_sync" matching predicate
```

Not reproducible on demand (40 filtered runs, 3 full `-race` passes under
load). Injecting a 1.5s delay before `ActivateBrowserBroadcasts` reproduces it
byte-identically, and with this amendment applied the same injection passes.

Note the shape: the test read a frame that is sent *before* the state it was
taken to prove — the same readiness confusion this ARD already records for the
UI's "Connected" string.

### Rule

`presence_sync`, `presence_leave` and `control_transfer` now survive the
window. `presence_update` does not: it carries transient per-user state
(cursor, activity) that the next one supersedes, and it is frequent enough to
crowd out the 256-frame cap.

`control_transfer` was checked rather than assumed. The startup `presence_sync`
stamps `is_owner` per user, so it carries who is driving *as of that browser's
join*; a handover inside the window is a delta with nothing to restate it, and
the next transfer only comes when someone next takes or drops control. Until
then the browser shows the wrong driver. `hijack_state` does not cover it —
that is the lease over the terminal, not DeckMux's collaborative control. Those
four are the complete set of frames DeckMux broadcasts through the hub.

Applied to Python, Go and C#, each with four mirrored cases that go red on
their own pre-fix rule (the three state-carrying frames) and green on it (the
`presence_update` exclusion, pinned so it is not later "fixed" by accident).

TypeScript had the `startupPendingBrowsers` skip set and the activation call
but no buffer behind them, so it dropped http frames as well as these. The
mechanism is now ported: `startupPendingFrames` on both hub surfaces, buffering
in `MessageRouter`, and a draining `activateBrowserBroadcasts` that is async for
the same reason C#'s is — delivering a backlog is I/O. All three shared
properties carry over (pending until drained, refuse at the cap, leave a failed
flush pending), with the same eleven cases as the reference.

Note `src/server/session-hub.ts` keeps both structures permanently empty: that
facade accepts no browsers, so nothing there is ever deferred. The live
mechanism is the one in `src/hub/`.

## Amendment (2026-09-02b): `snapshot` was excluded on an assumption

Both the original Decision and the first amendment kept dropping `snapshot`,
on the reasoning that "a newer snapshot supersedes itself on the next one."
That assumes there **is** a next one.

A terminal that emits one burst and then goes idle produces exactly one
snapshot. If it lands inside a browser's startup window it is dropped, and the
browser keeps the pre-burst screen its hello handed over — not for a moment,
but for the rest of the session, because nothing will change the screen again.

### Evidence

`quality (3.13)` failed on `test_telnet_screen_shows_received_data`:

```
AssertionError: browser never received a snapshot containing 'ECHO_BANNER';
the mock echo server data did not reach the screen buffer
```

The mock telnet server sends its banner once. Not reproducible on demand —
three full runs of the telnet e2e under eight CPU spinners were green in 3.5s
against a 10s timeout. Injecting a 2s delay before
`hub.activate_browser_broadcasts` reproduces it byte-identically, including the
same `hosted_session_runtime_failed ... 1012` line CI logged; with this
amendment applied, the same injection passes.

That test had been patched once before for a different timing bug
(`7056ebfc`, "stop a quiet slice ending the telnet snapshot wait"), which is
worth noting: the earlier fix made the wait robust, and the failure that
remained was the server dropping the frame, not the test giving up early.

### Rule

`snapshot` is now held, and **coalesced**: when a snapshot is buffered, any
snapshot already queued for that browser is dropped first. A snapshot is
absolute screen state rather than a delta, so only the newest is worth keeping
— and a terminal busy through the whole window cannot spend the 256-frame cap
on screens nobody will ever see. Inspect rows keep their arrival order around
it, which is pinned.

This also repairs the visible half of the `term` exclusion. Terminal bytes
arriving inside the window are still dropped, but the snapshot that follows
them now arrives, so the screen ends up correct without replaying output that
would print twice.

Applied to Python, Go, C# and TypeScript.

## Amendment (2026-12-25): the state of the session changes too

"Sent to the browser directly during startup" does not hold for `hijack_state`
either, nor for what the hello says of the worker and the input mode. Each is
true when it is sent. A hijack that began between that and the activation was
broadcast past the browser, and its page offered the keyboard until the hijack
changed again.

`hijack_state`, `worker_connected`, `worker_disconnected` and
`input_mode_changed` now survive the window. Of `hijack_state` the queue holds
only that there is one, and only the last: its owner is `me` for one browser and
`other` for the rest, so it is made when it is delivered. The rows are in
`security_output_golden.json`, `startup_states`.

## Amendment (2026-12-25): the initial screen does not cover the window

The decision kept dropping `term`, because `initial_snapshot` covers it. It does
not. That screen is taken when the browser is registered, so output that is
broadcast after the registration is on none, and the agent of a tunnel never sends
one: a viewer of a shared terminal lost what was printed while it connected, for
good. A session with a screen showed it only when the next one came.

So whatever is broadcast after the registration is held, in order, and sent after
the hello and the initial screen. Three things are not held as they are:

- **A screen stands for the output before it**, and for the screens before it.
- **Of the states of a hijack only that there was one.** Its owner is "me" for one
  browser and "other" for the rest, so it is made when it is delivered.
- **A `presence_update` is not held.** It says where a cursor is, and the next one
  says it again.

The output policy is asked when the frames are sent, for the role of that browser,
and one that fails ends the connection. The bound is that of the browser's outbox,
1,048,576 characters, in place of 256 frames. Past it the output is dropped, the
browser is sent the last screen, and the worker is asked for a new one; a browser
for which too much is held even so is closed with 1013. It used to stay, without
the newest rows and without a word.

Python: `bridge/hub/startup_backlog.py`. Every port is to replay `connecting` and
`connecting_policy` of the corpus `slowbrowser`.
