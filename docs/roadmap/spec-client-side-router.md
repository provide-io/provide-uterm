# Browser navigation

**Proposal** · [Roadmap](README.md)

The [React application](../../packages/provide-uterm-app/src/App.tsx) selects a
page from the server bootstrap. It already supports links to specific views.
[URL state](../../packages/provide-uterm-app/src/utils/urlState.ts) lets a view
update its query parameters without replacing the page.

Consider a client router if switching views needs to preserve more state.
Compare direct navigation, reload and Back/Forward behavior, including access
checks before rendering a session. Preserve extension-provided pages.
