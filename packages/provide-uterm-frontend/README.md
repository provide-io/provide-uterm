# provide-uterm-frontend

[Documentation by task](../../docs/README.md) · [Protocol support](../../docs/protocol-matrix.md) · [Release history](../../CHANGELOG.md)

Browser widgets for [uterm](../../README.md), built with TypeScript, Lit,
xterm.js and noVNC. This private workspace exports source modules. The
[React application](../provide-uterm-app/) hosts the widgets. For the Node
runtime see [provide-uterm-ts](../provide-uterm-ts/README.md).

## Embed or package the elements

See [Embed a uTerm terminal](EMBED.md) for module imports, per-element xterm
injection, fixed grids, local zoom and panning. Run
`npm run build:package --workspace=packages/provide-uterm-frontend` at the
repository root to generate the publishable ESM package in
`packages/provide-uterm-frontend/dist`. Run `npm pack ./dist` from this
workspace to make an exact-version archive without publishing. The package
contains declarations and styles, and leaves xterm.js as a peer dependency.

## Views

These are default Python server paths. Follow the [source quick start](../../README.md#quick-start)
for build and authentication details. The [VNC relay](../../README.md#remote-desktops-over-vnc)
requires a configured desktop and a backend that supports it.

| View | Route | Purpose |
|------|-------|---------|
| Dashboard | `/app/` | Session list, status overview |
| Session | `/app/session/{id}` | Terminal session viewer |
| Operator | `/app/operator/{id}` | Full operator console with sidebar |
| Inspect | `/app/inspect/{id}` | HTTP traffic inspection with intercept |
| Connect | `/app/connect` | Quick-connect to new sessions |
| Replay | `/app/replay/{id}` | Session replay viewer |
| VNC console | `/_terminal/vnc.html` | noVNC browser client via the VNC relay |
| Panels | `/_terminal/panels.html` | Arrange terminal and VNC views, share locations and replay visible output |

## Keyboard and screen reader controls

Open a session from the dashboard. Use **Manage** for operator controls.
The default ushell accepts complete messages and built-in commands.
In a PTY or SSH session, keystrokes go straight to the remote program.
**Keys** opens a text field for sending a sequence of keystrokes.

| Goal | Keys |
| --- | --- |
| Skip the application header | Tab to **Skip to content**, then Enter |
| Find an action or change the interface theme | Ctrl+K or Command+K outside the terminal and editable fields, or activate the magnifying glass |
| Choose an action | Type part of its name, use ↑ or ↓, then Enter. Escape closes the menu. |
| Leave an xterm terminal | Ctrl+Shift+F6, then Tab or Shift+Tab. Escape from the screen reader button resumes typing. |
| Toggle xterm screen reader mode | Ctrl+Shift+F6, then Space. The setting belongs to this terminal. |
| Leave a focused VNC canvas | Ctrl+Shift+F6 moves to the pane controls or the page action button |
| Review recorded events | Focus the seek slider. Use arrow keys for a single step or Home and End for the endpoints. |

A remote desktop sends pixels. The local controls have accessible names, but
a browser screen reader cannot infer the remote application's controls from
its framebuffer. Use accessibility tools on the remote desktop when needed.

Select the session name to switch sessions. **Copy session link** copies a
link for someone who already has access. It grants no permissions. Quick
connect can remember a host and port on this device when you opt in. A
server recording remembers your place in this tab when the same event is
still available. It never resumes playback automatically.

### Sending keys and finding actions

Use **Keys** to open the text field. Return, Esc, Ctrl+C and Tab insert
escape sequences at the cursor. Review the text before pressing Send.
↑ and ↓ recall up to 50 entries of at most 4096 characters each, in memory
for the current connection. Disconnecting or losing input access clears
that history. A leading space skips history and is sent to the terminal.
For sensitive input, type directly into the terminal.

The action menu lists enabled commands including **Analyze screen** and
the available **Who can type?** option. The dashboard and request inspector
keep filters in the address bar. Avoid secrets in filters. Replay links
with `?event=3` open the third event in the default window of up to 200
events. The position updates when you pause playback.

## Appearance

Use **Find an action** to choose light, dark, high contrast or system colors.
Live terminals follow the interface. In a terminal pane, select **Settings**
to choose custom backgrounds. Turn **Match app colors** back on to follow
the interface again. **Advanced appearance** holds the optional CRT, BBS/DOS
and Glass styles and their effects. Code is the default for new visitors.

## Who can type?

In a shared session, select your initials in the operator view to take, request
or release a turn when the server offers that option. The turn marker tells
teammates who plans to type. Other participants still have their usual access.
Select a teammate and **Jump to view** to find their position once. Use
**Follow view** to keep moving with them. Scroll independently to detach,
or choose **Live** to return to current output. Positions are relative to
each browser’s available history. Different line wrapping can shift the text.

In exclusive mode, **Take control** gives one authorized operator the keyboard.
Other windows show **Someone else has control**. Select **Release** when you're
done so another operator can take over.

The standalone terminal shows the session name, connection and fitted size
(columns × rows). The gear opens appearance settings. Press Escape or **Done**
to return to the settings button. In Panels, look for the gear in each pane’s
title bar.

## Review a session together

Choose **Open in Panels** from a session menu for two views of one session.
For different terminals choose **Build a workspace** on the dashboard and
select two to four live sources in pane order. The layout chooser shows
which arrangements fit the available sources. Templates arrange views without
launching any programs. A disabled desktop layout needs a desktop source.

For a direct link open `/_terminal/panels.html?term=build&fill=terminal` on your server, replacing
`build` with a session you can access. Use a comma-separated list of session IDs
to rotate through several terminals as you split. For VNC, start with a configured
[desktop relay](../../README.md#remote-desktops-over-vnc). Treat any URL containing
a desktop lease as private.

1. **Find the source.** Matching codes and colors identify views of the same source.
   On wider screens, pane numbers identify individual views. Select **+ label** to name a view.
   Use the focus button to enlarge one pane, **Tour** to cycle, and Escape to return.
2. **Share a location.** When participant presence is available, scroll to a line
   and select **Share view**. A second participant can **Jump** once or **Follow**
   until they interact with their terminal. Different wrapping or scrollback
   lengths can make the location approximate. Following leaves keyboard ownership
   unchanged.
3. **Review the output.** **Record** samples visible terminal text and VNC images
   twice per second in this tab. Stop and drag the timeline to inspect every pane
   together, or use a pane’s slider to inspect it independently. **Live** returns
   to current output. Recording stops after three minutes or at the estimated
   32 MiB sample limit. **Clear**, changing layout or reloading removes this local
   replay. Use the server recording feature for persistent history.
4. **Reuse the layout.** **Layouts** saves a named arrangement in this browser or
   exports JSON. The JSON contains labels and numbered source positions. Open the
   same sources in the same order before applying it. Leave private data out of
   labels. Applying a layout reconnects the panes.

### Pick up a workspace later

On the dashboard, select **Build a workspace**, choose the live terminals in
order and give the workspace a name. If you already saved a layout that uses
all those slots, you can select it too. **Save workspace** stores the name,
ordered terminal IDs and optional layout name in this browser profile. Anyone
using the profile can see these details. Avoid sensitive names on shared systems.

Select **Restore** to reconnect. If a session is missing, offline or inaccessible,
the dashboard shows which slot needs attention. A removed layout can be replaced
with the default arrangement. **Forget** removes the shortcut and leaves the
sessions running. Opening a saved layout from the dashboard applies it once.
Refreshing the Panels URL uses the default arrangement.

### Point out a detail on a shared desktop

Each operator needs their own authorized VNC connection to the same target.
Keep one common terminal with participant presence enabled open beside it in
Panels. If you open several terminal sources, the desktop uses the terminal
whose worker matches its own. Keep lease URLs private.

1. Select **Point**. Move over the desktop or use arrow keys on the button.
   Hold Shift for smaller steps. The target ID and relative position go to
   participants in that terminal through its presence pin. No desktop pixels
   or lease credentials travel in the pin.
2. On the other screen, choose the presenter under **Follow…** for a 2× view.
   Both controls act locally and suspend input to that desktop while active.
   The remote screen resolution and the other operator’s view stay unchanged.
3. With the control focused, press Escape to return to normal interaction.
   Stopping the pointer also returns followers to the full desktop.

## Check browser accessibility

Build the frontend and install Chromium as described in the browser test
instructions. From the repository root, run the checks with a local copy of
axe-core. The second command starts a temporary Python server on loopback.

```sh
npm install --prefix /tmp/uterm-a11y --ignore-scripts axe-core@4.14.1
uv run --frozen python scripts/check_browser_access.py /tmp/uterm-a11y/node_modules/axe-core/axe.min.js
```

The script checks desktop dark, phone light and narrow high-contrast views.
Use `--browser firefox` or `--browser webkit` to select a different engine.
Add `--reduced-motion --zoom` for reduced motion and layout sizes equivalent
to 200% and 400% zoom on a 1280 × 1024 display. Check native zoom separately.
The script reports incomplete axe checks separately. Use a screen reader to verify
the spoken order, changing ownership and output announcements. Test the
keyboard path on the operating systems you support, including shortcuts that
the desktop may intercept. Automated checks alone cannot establish conformance.

## Components

| Component | Purpose |
|-----------|---------|
| `hijack.ts` | HijackWidget — xterm.js terminal with hijack controls |
| `terminal.ts` | Terminal rendering and page wiring |
| `vnc-page.ts` / `vnc-url.ts` | VNC console page + binary WS URL helpers |
| [React HijackHost](../provide-uterm-app/src/components/widgets/HijackHost.tsx) | Hosts the hijack widget and wires control-transfer events |
| `app/deckmux/` | DeckMux overlay — avatar bar, edge indicators, control transfer |

## Embedding the terminal elements

`public.ts` (the package entry) exports `<uterm-session>` (`UtermSessionElement`,
terminal plus hijack chrome) and `<uterm-terminal>` (`TerminalElement`,
terminal only). Register them with `registerUtermElements()`, set `config`, and
call `connect()` / `disconnect()`.

For script-tag usage, the page loads xterm.js, its fit add-on and a `<link>` to its
`xterm.css`, all of one version. `<uterm-terminal>` is drawn in the page and uses
that stylesheet as it is. `<uterm-session>` has a shadow root, where it brings a
copy of the page's link, with its `integrity` and `crossorigin`; so the link must
be in the document before the element is. DeckMux brings its own styles.

Both elements reconnect by themselves, with backoff, when their socket closes.
They report the stream through public DOM events, so a page never needs their
private fields:

| Event | `detail` | Cancelable | When |
|-------|----------|------------|------|
| `uterm:connection` | `{ connected: boolean }` | no | The socket opened (`true`), or an open socket went away (`false`): a close, `disconnect()`, or a `connect()` that replaced it. Changes only. |
| `uterm:close` | `{ code: number, reason: string, wasClean: boolean, willReconnect: boolean, status: number \| null }` | yes | The server closed a socket, or it dropped (`code` 1006), whether it had opened or not. Fires before the reconnect is scheduled; `preventDefault()` cancels that reconnect. Not fired for `disconnect()`. |

Both bubble and are `composed`, and both fire for every socket the element
opens: the first `connect()`, its own reconnects, and manual reconnects. The
element's `connected` getter (read-only) gives the current state.

A `uterm:close` listener may call `disconnect()` or `connect()`, or remove the
element; the element then schedules no reconnect of its own for that close.
Removing a connected element disconnects it, and its `uterm:connection`
`{connected: false}` is dispatched after it has left the document, so only a
listener on the element itself hears that one.

Close codes in `FINAL_CLOSE_CODES` end the stream with no reconnect, listener or
not (`willReconnect` is `false`). Today that is only `4410` (`VIEWER_REVOKED_CLOSE_CODE`:
the server revoked this viewer's access, so a reconnect could only be refused).
A page may still call `connect()` again itself.

The server refuses a socket that is not for this person before it opens, and a
browser does not tell the page so (`code` 1006, as for a server that is gone).
The element therefore asks for the session over HTTP (`GET /api/sessions/{id}`,
with the page's cookies) when a socket ends that never opened. `status` is the
answer when it is `401`, `403` or `404`, and `null` otherwise. After two such
answers in a row the element stops, and says that there is no access to the
session, or that the sign-in has ended. Only sockets under `/ws/browser/{id}/term`
can be asked for; any other `wsUrl` keeps reconnecting.

After `4401` (`SIGN_IN_ENDED_CLOSE_CODE`: the sign-in has run out that the socket
was opened with) the element comes back by itself with the cookies there are
then. A page that renews the sign-in does so in its `uterm:close` listener. When
the element is refused three times it stops, says that the sign-in has ended, and
its last `uterm:close` has `willReconnect` `false`; `connect()` starts it again.

```ts
import { UTERM_CLOSE_EVENT, UTERM_CONNECTION_EVENT, VIEWER_REVOKED_CLOSE_CODE } from "provide-uterm-frontend";

element.addEventListener(UTERM_CONNECTION_EVENT, (e) => showLive(e.detail.connected));
element.addEventListener(UTERM_CLOSE_EVENT, (e) => {
  if (e.detail.code === VIEWER_REVOKED_CLOSE_CODE) showRevoked();
  else if (sessionIsOver()) e.preventDefault(); // do not reconnect
});
```

`UtermConnectionEventDetail` and `UtermCloseEventDetail` are exported as types,
and both events are declared on `HTMLElementEventMap`, so `addEventListener`
types `e.detail` without a cast. `<uterm-session>` also dispatches
`uterm:geometry` (`detail: {cols, rows}`) when the session's size changes.

### Theming `<uterm-session>`

Set CSS custom properties on the element or a parent. These defaults match
the dark Woven Terminal interface. Set them only on your embed if the rest
of your page should follow light, dark and high contrast preferences.

```css
uterm-session {
  --ut-bg: #071310;
  --ut-panel: #0c1c17;
  --ut-accent: #92ffbf;
  --ut-line: #27483c;
  --ut-ui: system-ui, sans-serif;
  --ut-mono: ui-monospace, monospace;
}
```

## Using the package with Vite

The package exports TypeScript source. When Vite 8 bundles it from
`node_modules`, configure Oxc to compile Lit field decorators with
`decorator.legacy` and `assumptions.setPublicClassFields` both set to `true`.
The application tsconfig alone does not cover installed dependencies.
See the [independent consumer configuration](../../tests/fixtures/browser-consumer/vite.config.ts).

## Build and test

From the repository root with Node.js 26+ and npm 10+, run

```bash
npm ci
npm run build:frontend
npm run typecheck:frontend
npm test --workspace=packages/provide-uterm-frontend
npm run test:browser-consumer
```

The last command installs, type-checks and bundles the independent consumer.
The [browser fixture](../../tests/fixtures/browser-consumer/) uses both
elements from the installed package.

The build writes the widgets, application and asset manifest under
`packages/provide-uterm-server/src/provide/uterm/server/frontend/`.
For the [Cloudflare Worker](../provide-uterm-cloudflare/README.md), follow
the additional vendoring steps. See also [FastAPI embedding](../../README.md#embed-a-terminal-in-fastapi)
and [HTTP inspection](../../docs/inspect.md).

### Exercise Panels on all five servers

Use a Unix development machine with the repository toolchains installed. From
the repository root, build the front end and the three compiled servers, then
run the browser checks. Python and TypeScript use their source entry points.

```sh
npm ci
npm run build:frontend
uv sync --frozen --group dev
uv run --frozen playwright install chromium
for lang in go csharp rust; do make -C "packages/provide-uterm-$lang" build-server; done
uv run --frozen python scripts/check_panels_servers.py
docker build -t uterm-test-vnc docker/vnc-lab
uv run --frozen python scripts/check_panels_vnc.py
```

Pass one or more of `python`, `go`, `csharp`, `rust` and `typescript` to either
script for a focused run. The terminal check uses two participants and an
isolated PTY. The VNC check requires Docker and verifies the pixels displayed by
each client through the relay. Both use loopback servers with test credentials.
The multi-backend Playwright workflow runs the terminal check on pull requests
and includes the desktop check on scheduled and manual runs.

## License

AGPL-3.0-or-later. Copyright (c) 2025-2026 provide.io llc.

### Recognize a participant across panes

A letter beside each name connects the participant list, scroll marker, terminal pin and desktop pointer when they share a presence ID. Two people named Lee can have the same color and still be distinguishable. Letters belong to the current page and can differ on another operator’s screen or after a reload. A letter identifies a participant locally. It grants no permissions. The turn label is advisory and the server still checks input rights.
