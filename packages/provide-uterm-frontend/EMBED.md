# Embed a uTerm terminal

The standalone package contains browser elements and their styles.
For a published version, replace `VERSION` with its exact release number.

```sh
npm install --save-exact provide-uterm-frontend@VERSION @xterm/xterm@6.0.0 @xterm/addon-fit@0.11.0
```

## Install from a checkout before publication

Build a versioned archive from a uTerm checkout with its workspace dependencies
installed. From the repository root, run

```sh
npm run build:package --workspace=packages/provide-uterm-frontend
npm pack ./packages/provide-uterm-frontend/dist
```

Copy the resulting archive into your application and replace `VERSION` below
with the exact version in its filename. Commit the lockfile to pin the archive
and the xterm.js modules together.

```sh
npm install --save-exact ./provide-uterm-frontend-VERSION.tgz @xterm/xterm@6.0.0 @xterm/addon-fit@0.11.0
```

## Create a terminal

The package ships ESM and TypeScript declarations. Register the elements once
before creating the first terminal.

```ts
import { registerUtermElements } from "provide-uterm-frontend";
import { xterm } from "provide-uterm-frontend/xterm";
import "@xterm/xterm/css/xterm.css";
import "provide-uterm-frontend/terminal.css";

registerUtermElements();
const terminal = document.createElement("uterm-terminal");
terminal.xterm = xterm;
terminal.config = { title: "Build", wsUrl: "/ws/raw/build/term" };
terminal.sizing.setGrid(120, 32);
document.querySelector("#terminal-panel")!.append(terminal);
terminal.connect();
```

Give the panel an explicit height. Set dependencies before mounting. To use
your own imports, assign `terminal.xterm = { Terminal, FitAddon }` with the
constructors from those same packages. Both forms avoid page globals.

The default mode adapts the grid to the panel. `setGrid(cols, rows)` fixes the
logical grid at 2–512 columns and 1–256 rows. The scrollbars pan over the
screen. Connect your own zoom and pan controls to `terminal.sizing.zoom = 1.5`
and `terminal.sizing.panBy(100, 0)`. Zoom accepts 0.5–4. These operations are
local to the viewer. `terminal.sizing.fitContainer()` restores automatic fitting.

Use `uterm-session` to add shared session controls. Its shadow root needs
xterm's CSS too. With Vite, import the CSS as text and assign it before mounting.

```ts
import stylesheet from "@xterm/xterm/css/xterm.css?inline";
const session = document.createElement("uterm-session");
session.xterm = { ...xterm, stylesheet };
session.config = { workerId: "build" };
document.querySelector("#session-panel")!.append(session);
session.connect();
```

Pass only trusted local stylesheet text. A page with a stylesheet link ending
in `/xterm.css` can omit the stylesheet property. Use `disconnect()` to stop
the connection and `dispose()` to release the widget and remove it.
