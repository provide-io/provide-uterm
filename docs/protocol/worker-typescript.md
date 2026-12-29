# TypeScript Worker differences

[Documentation](../README.md) / [Worker comparison](../cloudflare-divergence-matrix.md)

Each case compares the Python and TypeScript Workers. Implementation and
test paths start at `packages/provide-uterm-ts/src/cloudflare/` unless
indicated otherwise.

## T1. Lease ownership

**Python Worker** — Whoever is an admin of the session and knows the id of the live hijack

**TypeScript Worker** — Whoever acquired it: `409 owner_mismatch` for another caller. A hijack that a guest acquired goes by its id

A hijack id is in URLs, and so in logs. It does not say who is asking.

<details>
<summary>Implementation and regression tests</summary>

`hijack-routes.ts` (`requireOwn`)

`hijack-routes.test.ts`: *is nobody else, though they know the id*

</details>

## T3. Open mode

**Python Worker** — Allowed

**TypeScript Worker** — `409 hijack_unavailable_in_open_mode`, as FastAPI answers

In the open mode everybody types, so a hijack would lock out nobody.

<details>
<summary>Implementation and regression tests</summary>

`hijack-routes.ts` (`acquire`)

`hijack-routes.test.ts`: *is not for a session that everybody types in*

</details>

## T7. Browser message rate

**Python Worker** — Not limited

**TypeScript Worker** — 300 frames of input and 300 others in a second, then `rate_limited`

One socket could otherwise keep the object of a session busy for everybody else in it.

<details>
<summary>Implementation and regression tests</summary>

`session-messages.ts`

`session-messages.test.ts`: *is refused past so many frames in a second*

</details>

## T10. Unexpected errors

**Python Worker** — Not caught, so what the platform makes of them is the answer

**TypeScript Worker** — `500 internal error` as JSON with the security headers, and the text in the log

A client can read it, and what went wrong inside is nobody's business outside.

<details>
<summary>Implementation and regression tests</summary>

`worker.ts` (`handleRequest`)

`worker.test.ts`: *does not say what went wrong inside*

</details>

## T11. Default role

**Python Worker** — `JWT_DEFAULT_ROLE` is `operator` in the package's `wrangler.toml`

**TypeScript Worker** — It is `viewer` in this one

Whoever was given no role should be able to do the least.

<details>
<summary>Implementation and regression tests</summary>

`packages/provide-uterm-ts/wrangler.toml`

`src/testing/workerd/worker.scenario.ts`, which runs with that file

</details>

## T12. Event page size

**Python Worker** — As many as were asked for, of any size

**TypeScript Worker** — Also at most 8 MiB, with `has_more` where that cut something off

An object has 128 MiB, and an event may hold a whole screen.

<details>
<summary>Implementation and regression tests</summary>

`event-routes.ts` (`eventPage`)

`event-routes.test.ts`: *are no more at once than the object has room for*

</details>

## T25. Event patterns

**Python Worker** — Read by Python's `re`

**TypeScript Worker** — Written down again for ECMAScript, and searched for by that: a condition (`(?(1)…)`) is `422`, and a reference to a group that has not matched matches nothing

The Worker has no other engine. How long a search may take is counted the same way.

<details>
<summary>Implementation and regression tests</summary>

`src/patterns/source.ts`

`src/patterns/bounded.test.ts`

</details>

## T26. Invalid registry entries

**Python Worker** — Counts as one that was deleted, so the tokens of its tunnel end

**TypeScript Worker** — Counts as one that cannot be read, so what was known last stands

It says nothing of the session, and a deletion leaves no entry.

<details>
<summary>Implementation and regression tests</summary>

`registry.ts` (`readKvSession`)

`session-entry.test.ts`: *stays as it was when the entry is not an object, and is asked again soon*

</details>

## T27. Worker frame types

**Python Worker** — Bytes from any worker are read as frames of a tunnel, and text from a tunnel's agent as an ordinary worker's

**TypeScript Worker** — Bytes are for a tunnel's agent and text for any other worker; the other kind closes the socket with `1003`

A socket says at the start what is at its other end, and one that says something else is not that.

<details>
<summary>Implementation and regression tests</summary>

`session-runtime.ts`

`tunnel-socket.test.ts`: *speaks in bytes, and no other worker does*

</details>

## T28. Tunnel input mode

**Python Worker** — Not read

**TypeScript Worker** — Taken, as FastAPI does, but nobody loses the keyboard by it. A `snapshot` on the control channel is not read here either

`uterm share` asks for its session to be hijacked before somebody types.

<details>
<summary>Implementation and regression tests</summary>

`tunnel-socket.ts` (`obey`)

`tunnel-socket.test.ts`: *is everybody once it is open, unless the agent says otherwise*

</details>

## T29. Tunnel creation and token rotation

**Python Worker** — A name or type that is no text is taken as it is. Any session gets tokens by rotating

**TypeScript Worker** — Such a name or type is `422`. A session that is no tunnel is `404`

A mistake is said, and only a tunnel has an agent and guests.

<details>
<summary>Implementation and regression tests</summary>

`tunnel-routes.ts`

`tunnel-routes.test.ts`: *to rotate takes a tunnel*

</details>

## T31. Page methods and caching

**Python Worker** — Any method

**TypeScript Worker** — `GET` and `HEAD`, anything else is `405`. Pages and redirects are not cached

A page is only read, and it is one person's.

<details>
<summary>Implementation and regression tests</summary>

`assets.ts` (`serveAsset`)

`pages.test.ts`: *is anybody's, under the headers of every answer*<br>*is only read*

</details>

## T32. Link resolution during an outage

**Python Worker** — `404` while the registry cannot be read

**TypeScript Worker** — `503 registry_unavailable`

A link that is good should not look as if it were not.

<details>
<summary>Implementation and regression tests</summary>

`pages.ts` (`followLink`)

`pages.test.ts`: *is to be tried again while nobody can say*

</details>

## T33. Guest snapshots

**Python Worker** — How the session is (`GET /api/sessions/{id}`)

**TypeScript Worker** — That and its screen (`/snapshot`), which the session's page asks for. On FastAPI a link is good for all of the session's routes

Without it every guest is shown an error above the terminal. The screen is what the socket shows them anyway.

<details>
<summary>Implementation and regression tests</summary>

`worker.ts` (`GUEST_CAPABILITIES`)

`worker.test.ts`: *tells the guest of a session how it is and what it shows, and nothing else*

</details>

## T38. Image and recording limits

**Python Worker** — What the hosted server allows: 32 MiB, 67,108,864 pixels a frame. `render` needs Pillow, which is not among what it is put up with

**TypeScript Worker** — 8 MiB, 2,097,152 pixels a frame (1920x1080 is less), 67,108,864 in all, and 8,388,608 characters drawn. What is more is refused, a picture before it is decoded

A Worker has 128 MB for all that it does, in other sessions too.

<details>
<summary>Implementation and regression tests</summary>

`shell-media.ts`

`session-shell.test.ts`: *are as large as a Worker has room for*<br>`shell.scenario.ts`: *draws a photo, and none that a Worker has no room for*

</details>

## T40. Cross-tenant session views

**Python Worker** — Its record with neither the owner nor the tenant, and every frame but those of presence, as on FastAPI

**TypeScript Worker** — Of its record only what it is called, what it is and how it stands: neither what it connects to, nor the address that made it. Frames that a worker sends say no owner either, as its events do not

Whoever watches a terminal has no use for the rest.

<details>
<summary>Implementation and regression tests</summary>

`outsiders.ts`

`tenancy.test.ts`: *says to outsiders neither whose it is nor of which tenant*<br>*reaches an outsider's screen, and not who is there, also after a sleep*<br>`tenancy-edge.test.ts`: *has what is within reach, and what is for everybody without its people*

</details>
