# Cloudflare Worker security

Use the [Worker setup guide](../packages/provide-uterm-cloudflare/README.md)
for JWT configuration. See the [divergence matrix](cloudflare-divergence-matrix.md)
for differences from FastAPI and the [security comparison](security-language-parity.md)
for other backends.

## Browser credentials

The [JWT extractor](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/auth/jwt.py)
looks for a nonempty bearer token first and falls back to the
`CF_Authorization` cookie. A browser can attach that cookie automatically.
Cloudflare Access controls its attributes. Check the issued cookie in your
deployment, including its `SameSite` setting. A setting on an application
share cookie does not determine the Access cookie's behavior.

## Durable Object HTTP routes

The Python [Worker entry point](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/entry/handlers.py)
checks state-changing requests before routing them. The Durable Object’s
[HTTP dispatcher](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/api/http_routes/_dispatch.py)
repeats the check for `POST`, `PUT`, `PATCH` and `DELETE`. The
[TypeScript Worker](../packages/provide-uterm-ts/src/cloudflare/worker.ts)
also [checks these requests](../packages/provide-uterm-ts/src/cloudflare/http.ts).
A cross-site classification returns HTTP 403 with `cross_site_blocked`.

- With `Sec-Fetch-Site` present and nonempty, the guard checks for `cross-site`.
- Otherwise, it checks `Origin`. A value of `null` or a network location
  different from the request URL's host and port triggers refusal.
- With neither signal the guard makes no cross-site refusal. Authentication,
  session access and lease validation remain separate checks.

The Python Durable Object’s [request JSON reader](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/do/session_runtime/io.py)
checks for `application/json` in the content type. Missing or non-JSON types,
empty bodies, malformed JSON and non-object JSON yield an empty dictionary.
Each handler determines how to treat missing fields. A streamed body over
the [2 MiB limit](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/api/_body.py)
returns HTTP 413. Sending input through
the [lease API](protocol/sessions.md#hijack-control) also requires the current
lease identifier.

## Verification

Run the [dispatcher tests](../packages/provide-uterm-cloudflare/tests/test_http_routes_csrf.py)
after [setting up the Worker tests](TESTING.md#running-tests).

```bash
uv run --frozen --package provide-uterm-cloudflare --extra dev pytest -q packages/provide-uterm-cloudflare/tests/test_http_routes_csrf.py
```

Those tests exercise the application guard with local requests. They do not
inspect the Access policy or cookie attributes of a deployed Worker.

## Operator action — somebody has to be an admin

Without an admin nobody gets a shell, sees a session that nobody described, or
deletes many at once. A token of Cloudflare Access has no role of its own, so an
admin is made by one of these:

- **By address.** `JWT_ADMIN_EMAILS` lists the addresses of the admins, with
  commas between them. Whose token has one of them as its `email` is an admin,
  whatever else the token says of roles. Whole addresses are compared, in lower
  case; there are no wildcards, and an entry that is no address keeps the Worker
  from starting. An address with `email_verified` other than true counts for
  nothing, and a service token never has one. The admin of a tenant, or of one
  session (`admin_session_scope`), stays that.
- **By a role of the identity provider**, once Access passes it on: set
  `JWT_ROLES_CLAIM` to `custom.roles`, for example, and `JWT_ROLE_MAP` if the
  provider calls it something else.

Set the list as a secret, not in `wrangler.toml`, which others may read:

```bash
npx wrangler secret put JWT_ADMIN_EMAILS
```

Only list addresses that the provider verifies: whoever can choose the address
in their own token chooses to be an admin.

## An admin of one session only

An issuer can confine the admin role of a token to one session with the claim
`admin_session_scope`, as on the hosted server, or with the one that
`JWT_ADMIN_SESSION_SCOPE_CLAIM` names. That may be a path: with Cloudflare Access
it is `custom.admin_session_scope`. Whoever holds such a token is an
admin of that session and has no admin role anywhere else. A token whose claim is
not a session id is refused with a 401, because it was meant to be confined. A
claim that stands anywhere else than where the setting says confines nobody, and
neither does one that Access cut off: see the next section.

## Sessions belong to a tenant

A session, a tunnel, a login and a connection profile store the `tenant_id` of
whoever makes them, and the rules are those of the hosted server: see
[Sessions belong to a tenant](security-considerations.md#sessions-belong-to-a-tenant).
What is of another tenant answers 404, as an id that nobody has. Both are held
to the same corpus, `tenantaccess_golden.json`.

The tenant is the claim of the sign-in's token that `JWT_TENANT_CLAIM` names,
`tenant_id` unless it is set. Cloudflare Access puts what an identity provider
says below `custom`, and only what its settings name there: with it, set
`JWT_TENANT_CLAIM` to `custom.tenant_id`. `JWT_ROLES_CLAIM` and `JWT_SCOPES_CLAIM`
may be such a path, too. A claim that has the whole text for its name comes
first, for a name may have dots of its own. A token without the claim is of no
tenant, and one with a value that is no tenant id is refused with a 401, because
it was meant to be confined. Have Access put nothing below `custom` that is not
needed: what is longer than about 1 KB is cut, and a tenant that is cut off is none.

- **An admin without a tenant administers the whole deployment.** That is
  everybody whose token has the admin role and no tenant: also by
  `JWT_DEFAULT_ROLE=admin`, and a service token with `JWT_SERVICE_TOKEN_ADMIN`.
  Do not give the role without a tenant to somebody who is the admin of one.
- A link to a tunnel is good for its session, whichever tenant its holder is of.
- The id of a login (`pam-{user}-{terminal}`) does not say the tenant. While the
  login of one tenant lasts, the same id is refused to another with a 409. The
  next login gets a session with nothing in it of the one before.

### Operator action — what is stored without a tenant

What was made before sign-ins had a tenant has none, and belongs to nobody who
has one. It cannot be given one: no request may name a tenant. An admin without
a tenant finds it (`UTERM_URL` is the deployment, `UTERM_JWT` that admin's token):

```bash
for what in sessions profiles; do
  curl -s -H "Authorization: Bearer $UTERM_JWT" "$UTERM_URL/api/$what" |
    jq -r --arg what "$what" '.[] | select(.tenant_id == null) | [$what, .session_id // .profile_id, .owner // "-"] | @tsv'
done
```

Tunnels and logins are among the sessions, as `tunnel-…` and `pam-…`. Whatever
is still wanted is made again by somebody of the tenant; the rest is deleted
(`DELETE /api/sessions/{id}`, `DELETE /api/profiles/{id}`). Deleting a session
erases its recording.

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

## What is kept of a session's output

The events of a session are its recording, and what webhooks are told. As on the
hosted server, what a worker or a tunnel's agent printed, a screen and an
analysis are kept without the secrets that the default rules know by their looks
(`api/_redaction_rules.py`), and an event has at most 8192 characters of what was
printed. Of a longer piece no more than the first 16384 are looked through, and
what may be a part of a secret at their end is not kept. There is no setting for
any of it. Whoever is watching gets the terminal as
it is, and so does whoever reads the last screen.

## The shell of the edge is for admins

A session with the connector type `ushell` runs its commands in the Durable
Object itself, and its id begins with `ushell-`. The commands reach every
session and the registry (`sessions kill`, `kv set`, `kv delete`) without asking
who types them. So only an admin of the whole deployment, who is one without a
tenant and by the caller's own sign-in, not by the claim `admin_session_scope`,
makes such a session or a profile of one, connects to it, or gets anything of it: its terminal, its status, its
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

Whoever is watching and may not any more is closed with
`4403 your access to this session has changed`.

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
