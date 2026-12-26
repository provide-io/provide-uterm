# Cloudflare Worker — CSRF / cross-origin hardening

The Cloudflare Durable Object backend authenticates browser requests with the
`CF_Authorization` cookie (`auth/jwt.py::extract_bearer_or_cookie`). Because a
cookie is an *ambient* credential, state-changing routes need explicit
cross-site-request-forgery (CSRF) defenses. This note records the defense model
and the one setting that must be verified outside this repo.

## Operator action — verify `CF_Authorization` is `SameSite=Lax`

`CF_Authorization` is issued and its attributes (including `SameSite`) are set by
**Cloudflare Access**, not by this application — the worker only *reads* it. The
strongest single mitigation is to ensure Cloudflare Access issues it as
`SameSite=Lax` (the default for the app's own cookies, e.g.
`entry/share_tokens.py`), so browsers never attach it to a cross-site `POST`/
`fetch`. Confirm this in the Cloudflare Access / Zero Trust configuration for the
deployment. **The code defenses below do not depend on this** — they hold even if
Cloudflare issues the cookie `SameSite=None` — but verifying it is defense in
depth and removes the entire class of attack at the edge.

## Code defenses (do not rely on the cookie's SameSite)

1. **Per-lease nonce on the highest-risk route.** Keystroke injection
   (`POST .../hijack/{hijack_id}/send`) requires the active `hijack_id` — a
   `uuid.uuid4()` minted server-side on `acquire`, returned only to the
   legitimate admin and never broadcast. An attacker cannot guess it or read it
   cross-origin (no CORS), so they cannot construct the URL. This already blocks
   the headline "CSRF → keystroke RCE" vector.

2. **Cross-site request guard** (`api/_cross_site.py::is_cross_site`).
   Every state-changing method (`POST`/`PUT`/`PATCH`/`DELETE`) is rejected with
   `403 cross_site_blocked`, by the Worker before any route and by a session's
   object again, when it looks like a cross-site *browser* request —
   primary signal `Sec-Fetch-Site: cross-site` (sent by all modern browsers),
   `Origin`-vs-host as the fallback, opaque `Origin: null` treated as cross-site.
   Non-browser clients (CLI, worker, server-to-server) send neither header and
   are unaffected — CSRF requires an ambient browser cookie they do not carry.
   This closes the nonce-less admin routes (`hijack/acquire`, `input_mode`,
   `disconnect_worker`).

3. **Content-Type enforcement** (`do/session_runtime/io.py::request_json`).
   Request bodies are parsed only when `Content-Type` is `application/json`. A
   CSRF "simple request" must use `text/plain`/form encodings to skip the CORS
   preflight; requiring `application/json` forces a preflight that the worker
   (which exposes no permissive CORS handler) fails — so the forged `POST` is
   never sent.

These are layered: (1) protects the RCE path structurally, (2) is the general
guard for all mutating routes, and (3) is belt-and-suspenders that also forces a
preflight. None requires CORS handlers or anti-CSRF tokens to be added.

## An admin of one session only

An issuer can confine the admin role of a token to one session with the claim
`admin_session_scope`, as on the hosted server. Whoever holds such a token is an
admin of that session and has no admin role anywhere else. A token whose claim is
not a session id is refused with a 401, because it was meant to be confined.

## What a tunnel agent can say

On its HTTP channel an agent sends the messages of HTTP inspection. One whose
`type` does not begin with `http`, such as a `hijack_state`, would pass for the
session's own word, so it goes to no browser. Neither does one that a browser
could not read.

## How deep JSON may nest

The Worker counts the levels of JSON from outside before it parses it, brackets
in strings aside: at most 32 in a control frame or a message of a tunnel, as on
the hosted server, and at most 64 in a token, a request's body, a key set, or an
entry of the registry. Deeper JSON gets the answer that malformed JSON gets.

## The shell of the edge is for admins

A session with the connector type `ushell` runs its commands in the Durable
Object itself, and its id begins with `ushell-`. The commands reach every
session and the registry (`sessions kill`, `kv set`, `kv delete`) without asking
who types them. So only an admin of the whole deployment, by the caller's own
sign-in and not by the claim `admin_session_scope`, makes such a session or a
profile of one, connects to it, or gets anything of it: its terminal, its status, its
events, its recording. That holds whoever owns it, whatever its visibility, for
sessions from before this rule, and for ids that the registry does not know.
Share and control links and invitations never open one, no worker or raw socket
connects to one, and nobody but an admin finds one in the listing.

Its commands `fetch`, `render` and `cast` ask whatever address an admin names.
Set the variable `SECURITY_USHELL_BLOCK_PRIVATE_ADDRESSES = "true"` to keep them
to the internet, as `security.ushell_block_private_addresses` does on the hosted
server. It is off by default, and a value that is neither yes nor no stops the
Worker. Each request, that of a redirect too, then passes the guard of the
webhooks: loopback, private, link-local and cloud metadata addresses are refused
in every spelling, as are names of a single part. A Worker cannot resolve a name
to look at its addresses; Cloudflare connects it to no private one. The metadata
address of a cloud (`169.254.169.254`) hands out the credentials of the machine
that asks. A Worker has no such machine, but switch the setting on wherever its
requests can reach a network of your own.

## Operator action — sessions stored as public by mistake

Until the fix "keep a session private until somebody said what it is", one miss
or failure of the session registry was stored for good as "public, no owner".
Such a session is open to everybody who is signed in. The Worker cannot tell
one from a session that somebody made public on purpose, so it changes none of
them; an admin has to look.

**Find them.** They were stored without anybody's description, so they have no
owner and the connector type `unknown`. As an admin, list the sessions and pick
those (`UTERM_URL` is the deployment, `UTERM_JWT` an admin's token):

```bash
curl -s -H "Authorization: Bearer $UTERM_JWT" "$UTERM_URL/api/sessions" |
  jq -r '.[] | select(.visibility == "public" and .owner == null and .connector_type == "unknown") | .session_id'
```

The list comes from the registry, and has only sessions that are known there. A
session that is not connected at the moment can be missing from it and still be
stored in its object, so ask each session you know of by its id as well:
`GET /api/sessions/{id}` answers from the object.

**Close them.** Make each one private that nobody made public on purpose. That
leaves it to admins, as it has no owner:

```bash
curl -s -X PATCH -H "Authorization: Bearer $UTERM_JWT" -H "Content-Type: application/json" \
  -d '{"visibility": "private"}' "$UTERM_URL/api/sessions/{id}"
```

A browser that is watching already keeps watching. Only
`DELETE /api/sessions/{id}`, which ends the session for good, closes its socket.

## Operator action — sessions deleted before deleting erased them

`DELETE /api/sessions/{id}`, and `DELETE /api/sessions` for each session that it
ends, erases what the session's object stored: the events,
which are its recording, the last screen, the description, resume tokens, and
webhooks with their signing keys. Until the fix "erase a session that is deleted"
all but the screen stayed in the object's database for good, without anybody
being able to read it over the API. **Deleting cannot be undone:** the recording
goes with the session, so download it first if you want to keep it
(`GET /api/sessions/{id}/recording/download`).

An object erases what is left the next time it is asked for anything. That a
session was deleted is not listed anywhere, so take the ids from your own logs
and ask for each one as an admin. The answer is `404`:

```bash
curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $UTERM_JWT" "$UTERM_URL/api/sessions/{id}"
```

Replace a signing key that you use elsewhere too. Cloudflare's point-in-time
recovery of a SQLite-backed object keeps its earlier contents for up to 30 days.
