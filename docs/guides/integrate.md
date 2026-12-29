# Embed a terminal in your app

[Run a FastAPI echo server](https://uterm.io/get-started/#embed) to check that a keystroke travels to the server and back. For an existing app, choose the integration below.

## Embed a terminal in FastAPI

```python
from fastapi import FastAPI
from provide.uterm.fastapi_utils import mount_terminal_ui

app = FastAPI()
mount_terminal_ui(app)  # serves at /terminal
```

This mounts the browser assets. Your application still needs a WebSocket
endpoint that connects the browser to a terminal session.

## Extend the browser application

Browser consumers can register CSS theme tokens, navigation entries, custom page kinds,
and one authentication adapter without importing internal source paths:

```tsx
import {
  App,
  applyThemeTokens,
  createUtermExtensionRegistry,
} from "provide-uterm-app";

const extensions = createUtermExtensionRegistry();
extensions.register({
  id: "my-console",
  themeTokens: { "--bg-primary": "#050302" },
  navigation: [{ id: "reports", label: "Reports", href: "/reports", pageKind: "reports" }],
  pages: [{ kind: "reports", component: ({ bootstrap }) => <h1>{bootstrap.title}</h1> }],
  auth: {
    resolve: async () => ({ subject: "external-user", roles: ["reader"] }),
    authorize: (identity, capability) =>
      identity.roles.includes("reader") && capability === "reports.read",
  },
});

applyThemeTokens(document.documentElement, extensions.snapshot().themeTokens);
root.render(<App bootstrap={bootstrap} extensions={extensions} />);
```

The React package also exports `SessionPage`, `TerminalHost`, `ReplayPage`, and
`HijackHost`. The framework-neutral `provide-uterm-frontend` package exports
`TerminalElement`, `UtermSessionElement`, `registerUtermElements`, and the DeckMux types.
Import `DeckMux` from the explicit `provide-uterm-frontend/deckmux` subpath. Other package
subpaths expose the terminal and session elements and DeckMux CSS directly.

Install both browser packages from a reviewed local checkout. Use a TypeScript-aware bundler such as Vite to compile the source. [Follow the Vite example](../../packages/provide-uterm-frontend/README.md#using-the-package-with-vite) to include the styles.

[Documentation by task](../README.md) · [Compare servers](../protocol-matrix.md)
