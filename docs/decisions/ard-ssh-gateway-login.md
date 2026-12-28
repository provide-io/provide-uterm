# ARD: Logging in with an SSH key through the gateway

**Accepted.** The Python, Go, C#, Rust and TypeScript hosted servers support
SSH gateway login. The two Workers do not expose these routes. See the
[login protocol](../protocol/sessions.md#logging-in-through-an-ssh-gateway)
for deployment settings.

## Problem

The SSH gateway checks a person's key and then opens the server's terminal
socket without any login. The server refuses a socket without one, so nobody
who comes through the gateway gets in. The gateway does send an `identity`
frame, signed with a shared secret, but only after the socket is open, and no
server reads it. The signature has no time and no nonce, so a copy could be used
for ever. Two settings, `auth.upstream_proxy_secret` and
`auth.require_upstream_proxy_secret`, promise a check that does not exist.

## What a person sees

1. They add their public key to their account once: on the page `/app/ssh-keys`,
   or with `uterm ssh-key add ~/.ssh/id_ed25519.pub`.
2. `ssh SESSION@gateway` opens that session. `ssh gateway`, or a user name that
   is no session they may open, shows the sessions they may open, by number.
   Nothing says whether a session of that name exists.
3. The first line is `Signed in as SUBJECT (ROLE)`.
4. An unknown key is refused by SSH itself, so that the client goes on to its
   next key. The SSH banner then says that the key is not known here, gives its
   fingerprint and the address of the page where it is added.
5. Removing a key ends the connections made with it at once.

## Trust

- **The person** proves to the gateway that they hold the key (SSH does this).
- **The gateway** proves to the server which gateway it is, and says which key
  was used, from where, and for which session. It says nothing about who the
  person is or what they may do.
- **The server** looks the key up and decides subject, tenant and role.

A gateway that is broken into can therefore pretend that a registered key was
used. That is the limit of what it can do: it cannot invent a person or a role,
it never gets an admin unless the operator allowed that for this one gateway,
and it reaches only the three doors below.

## Configuration

Server:

```toml
[[auth.gateways]]
id = "office"                      # [a-z0-9][a-z0-9-]{0,62}, unique
public_key = "-----BEGIN PUBLIC KEY-----..."   # P-256
allow_admin = false                # default

[auth]
ssh_key_max_idle_days = 30         # default; 1 to 365
```

- Without a gateway in the list the feature does not exist: its doors answer as
  if they were not there, and no key can be registered.
- With one, the server needs `server.public_base_url` written out, `https`
  unless the host is loopback, and `control_plane.backend = "sqlite"` unless it
  binds to loopback: registered keys must survive a restart. Otherwise it does
  not start, and the message names the setting.
- An invalid or repeated `id` or key, or a key on another curve, is an error at
  start. Two PEM texts of one key are one key.
- An address that `--host` or `--port` put together is not written out, whatever
  the file says. An SQLite database in memory survives no restart either.

Gateway, a command of its own, `uterm gateway`:

```
uterm gateway init DIR                       # makes both key pairs, prints the server's lines
uterm gateway run --server URL --id ID --keys DIR [--bind ADDR] [--port PORT]
```

- `init` writes the gateway's private key and the SSH host key with mode 0600
  and never overwrites a file. `run` refuses files that others can read.
- The host key is never made up at start: a host key that changes teaches
  people to ignore the warning.
- `URL` is `https`, or `http` to a loopback address. The certificate is always
  checked; a private authority is given with `--ca FILE`.
- Only public-key login exists. No password, no keyboard-interactive, no `none`,
  no forwarding, no agent, no exec, no subsystem, no environment besides `TERM`
  and `COLORTERM`.

- The key files are `gateway_key.pem` (PKCS #8) and `ssh_host_ed25519_key`
  (OpenSSH), neither with a passphrase. `init` proposes the name of `DIR` as the
  `id` when it is one, else `gateway`, and prints the host key and its fingerprint.
- Neither a proxy of the environment nor a redirect is followed, and an answer is
  read only if it has the status, the form and at most the size (4 MiB) it should
  have, uncompressed and within 10 seconds. Anything else is "cannot check at the
  moment".

A visit at the gateway:

- A key of a kind that no server takes is refused without a question, with the
  reason of the corpus `sshkeys`. One banner serves an unknown key and one that
  the idle limit stopped, because the server does not tell the gateway which it
  is: `The key FINGERPRINT is not known here, or its holder has not signed in for a
  while.` and `Sign in and look at URL/app/ssh-keys`. If the server cannot be
  asked: `The server cannot be asked at the moment. Please try again later.`
- A server that answers 404 at the two doors has no SSH login; a Worker at the
  edge is one. A gateway asks once at its start, before it listens, about its own
  host key, says `URL has no SSH login` and ends; if that turns out later, a
  visitor is told `This server has no SSH login.` Any other answer, or none, does
  not keep it from beginning: the server may come up after its gateway.
- A signature with SHA-1 (`ssh-rsa`) is refused even if the SSH library takes it.
  Whoever only offers a key has proved nothing: the key that counts is the one
  whose signature was good.
- The list is numbered in the order of the server's answer: `NUMBER  NAME  (ID)`,
  without the id where it is the name. A number and Enter open a session, `q`,
  Ctrl-C, Ctrl-D and five minutes without a choice leave. What was typed after
  Enter goes to the session.
- Terminal data is text and is sent as UTF-8 in both directions; `TERM` and
  `COLORTERM` choose the colours. A `snapshot` is painted as the web page paints
  it, and the first one moves what was there up instead of erasing it.
  `approval_pending`, `worker_disconnected` and `error` are shown as a line of
  their own; every other frame, `redirect` too, does nothing.
- 1000 ends the visit, 4403 with its reason, 1008 and a 403 with `The session
  cannot be opened.`, and so does a 401 with `The server does not let you in with
  this key.` After anything else the gateway tries again every 3 seconds, 12 times;
  a connection that lasted a minute begins the count anew. What is typed meanwhile
  is dropped, and Ctrl-C leaves.

`uterm ssh-key add FILE | list | remove KEY` take `--server` (a server on this
machine if left out), `--ca`, `--token` and `--token-file`. `add` reads the file as
the server will and so never sends a private key; `--name` is the key's comment if
left out. An admin gives a key to somebody else with `--subject`, `--role` and
`--days`, and sees everybody's with `list --all`. The token goes to an `https`
address or a loopback one only.

`uterm listen` keeps its telnet listener for other servers. It loses its SSH
listener with all its options.

## The pass

A JWT made for one request, in `Authorization: UtermGateway TOKEN`.

| Part | Value |
|---|---|
| header `alg` | `ES256`, nothing else; the verifier never takes it from the token |
| header `typ` | `uterm-gateway+jwt`, compared exactly |
| `iss` | the gateway's `id`; selects the public key |
| `aud` | the origin of `server.public_base_url`, one string |
| `iat`, `exp` | whole seconds; `exp - iat` at most 60; `auth.clock_skew_seconds` applies, at most 15 here and at most 3 for a clock that is ahead |
| `jti` | 128 random bits as 32 lowercase hex digits; accepted once |
| `act` | `key`, `sessions` or `open`: the one door it opens |
| `fp` | the key's fingerprint, `SHA256:` and 43 characters |
| `ip` | the person's address as the gateway sees it, for audit only |
| `sid` | the session, with `open` only |

A missing, additional or mistyped claim refuses the pass, and so does a second
`Authorization` header, or a cookie or API key in the same request. `jti`s are
kept until the pass has expired, skew included, in a table of 100,000 at most;
when it is full, a pass is refused, never an entry dropped. The signature is
checked before the `jti` is stored, so that nobody without a gateway's key can
fill it.

What the corpus `gatewaypass` holds every port to, in this order:

- The scheme is recognised in any letter case, in any of several `Authorization`
  headers and also where a proxy has joined them with a comma. A request that
  carries one is judged as a pass and never by another kind of login; away from
  the three doors it is refused.
- One space, then at most 4,096 characters: three parts in base64url without
  padding, each in the one spelling its bytes have. Header and claims are JSON
  objects in UTF-8; a name that comes twice, or half of a surrogate pair, is
  refused.
- The header holds `alg` and `typ` and nothing else. `iat` and `exp` are written
  in digits alone, no larger than 2^53-1. `jti`, `fp` and `iss` have exactly the
  form above. `sid` is what may name a session, at most 200 bytes. `ip` is an
  address in its one short form without a zone; an IPv4 address is never written
  as the IPv6 address it maps to.
- The signature is 64 bytes, the two numbers one after the other.
- A pass is good while `iat - ahead <= now < exp + skew` and `exp - iat` is
  between 1 and 60. `ahead` is the skew, but at most 3 seconds. The table of used
  passes begins empty, so nothing is good that may have been used before the
  server started: one with an `iat` before that moment plus `ahead` is refused.
  A server therefore takes no pass in its first 3 seconds, or a little longer
  from a gateway whose clock is behind, and a gateway whose clock is more than 3
  seconds ahead is refused always; the log says `before_start` and `not_yet`.
- The limit of 100 a second counts all three doors. It is asked once the pass has
  proved good and before its `jti` is stored, so that one gateway cannot fill the
  table for the others.
- The origin is lower case, without the port its scheme has anyway, and an IPv6
  address is in its shortest form. A URL with a user, a query or a fragment is
  refused.
- Nothing that an unverified pass says is written to a log or the audit trail.

Every refusal gives the same answer, 401 `{"detail":"authentication required"}`,
and says why only in the log and the audit trail. There are two exceptions, for a
pass that a configured gateway has signed. One that comes too often is answered
with 429. One that is refused as `before_start` is answered with 503
`{"detail":"the server has just started: try again in a moment"}`: to a gateway,
401 means that the person is not let in, and it would end the visits that it
wants to go on with after a restart. After any other refusal it tries again, or
says that the server cannot be asked at the moment. Neither says anything about
the key.

## The three doors

| Door | `act` | Answer |
|---|---|---|
| `POST /api/gateway/key` | `key` | `{"known": true}` or `{"known": false}` |
| `GET /api/gateway/sessions` | `sessions` | id and display name of the sessions this person may open |
| `GET /ws/browser/{sid}/term` | `open` | the terminal socket, for the session in `sid` only |

A pass is good nowhere else, whatever `auth.mode` is. At a door the person is an
ordinary principal and every ordinary rule applies: visibility, tenant, roles,
leases, policies, `ushell` for admins alone. `claims` carries `gateway` and
`ssh_key` for audit and policy webhooks. A share link counts for nothing here.

Sessions belong to a tenant (`docs/security-considerations.md`), and a key stands
for somebody of the tenant that it was registered in: it lists and opens the
sessions of that one, and watches public ones.

What the corpus `gatewaylogin` holds every port to, step by step:

- The pass is judged before every other way to log in, the shortcut for browser
  tests included, and never shown to an identity provider: not when the request
  comes, nor later for what the person types.
- The answer of `sessions` is `subject`, `role` (what is left of it at this
  gateway) and `sessions`, each `session_id` and `display_name`, in the order of
  the ids' code points. At the two other doors a key that opens nothing is a
  refusal like any other. The doors do not open to an ordinary login: 401.
- A session the person may not open and one that does not exist end the socket in
  the same way, as they do for anybody who is signed in.
- The socket is good for the session in `sid` and nothing beside it: `fanout_send`,
  which types into a group of sessions, is refused there to an admin as well.
- 429 has the body `{"detail":"too many requests"}`; on the socket it and 503 come
  before the upgrade, like 401.

## Who a key stands for

A registered key holds: fingerprint, public key, type, a name, subject, tenant,
role, when it was added and by whom, when it was last used, an optional expiry.

- **A person adds their own key** while signed in in the ordinary way. A share
  link, an API key, a role confined to one session and a gateway cannot. The key
  takes subject, tenant and role from that sign-in.
  What makes a sign-in an ordinary one is the section `sign_ins` of the corpus: a
  token narrowed to some scopes is none either. The key of somebody without a
  tenant is one without a tenant.
- **The role follows the person.** Each later ordinary sign-in of the same
  subject and tenant, which is any request they make while signed in, updates role
  and `last_seen` of their keys: a new role at once, `last_seen` once a minute at
  most. Using the key does not count, nor does an API key. A key whose
  person has not signed in for `ssh_key_max_idle_days` is refused until they do,
  and the banner says so. Without this a key would outlive the account behind it.
- **An admin adds a key for somebody else** or for a program, with subject and
  role, in the admin's own tenant, and with an expiry of at most 365 days in
  place of the idle limit. The role is at most the admin's. Such a key is only
  ever lowered to the role its subject signs in with, never raised. All three of
  `subject`, `role` and `expires_in_s` are given, or none; the last is a whole
  number from 60. A subject is 1 to 256 characters under the rules of a name, and
  never `anonymous`, a share link or an API key.
- **Never more than operator** through a gateway, unless it has `allow_admin`.
- A fingerprint is registered once per server: 409 for a second time, without
  saying whose it is. At most 20 keys per subject, 100,000 per server.
- Accepted: `ssh-ed25519`, `ecdsa-sha2-nistp256/384/521`, their `sk-` forms, and
  RSA from 3072 bits with SHA-2. Refused: DSA, shorter RSA, certificates, any
  line with options, more than one line, more than 16 KiB.
- The corpus `sshkeys` holds the reading of a line, and what the person is told.
  Also refused are RSA beyond 16,384 bits or with an exponent that is even, below
  3 or from 2^24, a blob or a base64 text that is not the one spelling of its key,
  and control characters anywhere in the line. A private key is refused by name.
  Whether a point is on its curve is not asked: with one that is not, nobody can
  log in. Type and blob are kept, the comment is not.
- A key needs a name: 1 to 64 characters without controls, line separators or
  marks of direction. The spaces around it are dropped.

| Route | Who | |
|---|---|---|
| `GET /api/ssh-keys` | signed in | their own; an admin with `?all=true` those of the tenant or, without one, of the whole server |
| `POST /api/ssh-keys` | signed in | `public_key`, `name`; an admin also `subject`, `role`, `expires_in_s` |
| `DELETE /api/ssh-keys/{fingerprint}` | the person, an admin of the tenant, an admin without a tenant | ends its connections; 404 for anybody else |

The page `/app/ssh-keys` shows a person their own keys, adds one and removes one;
keys for others are given with `uterm ssh-key`. It is there when the server has a
gateway. With another `ui.app_path` it is among the other pages, and
`/app/ssh-keys`, which is what every gateway names, leads there with a relative
307. It loads nothing from another host, not even xterm.js: what runs in it could
register a key. It does not send a private key that somebody pastes. The corpus
`pages` holds it as `ssh-keys`.

A key is shown with everything it holds and with `refused`: null while it is good,
else `idle_key` or `expired_key`. A field that is not in the table is an error, and
so is a body that is not `application/json`, which a form on another page could send.

## Ending a connection

The server keeps the key with each socket opened through a gateway. When the key
is removed, expires, passes the idle limit, or its role changes, it closes the
sockets within a second with code 4403, and any lease held through them ends. A key
that was removed and registered again is another key. From that moment nothing more
is read from the socket or sent to it, whether or not the other end answers the
close. The role that counts is the one left at this gateway: a rise that it caps
anyway ends nothing. The reason is one of the four in the corpus. The
gateway prints the reason and does not reconnect after 4403. After other closes
it reconnects as before, with a new pass each time.

A key that cannot be looked up, because the store does not answer, has not ended.
The server tries again after 1, 2, 4 seconds and so on, at most a minute apart,
and closes the sockets with 4403 `this SSH key cannot be checked at the moment`
after 5 minutes without any lookup. A key that turns out to have ended when the
store is back ends at once, and nobody new gets in meanwhile. The schedule is
`patience` in the corpus `withdrawn`.

A socket opened through a gateway also ends like any other when the session is
no longer the person's to see (`docs/security-considerations.md`).

## Limits

- The gateway allows 6 keys per connection, 30 seconds until login, 10
  connections at a time that are not logged in yet per address (an IPv6 address
  counts by its /64), and 1,000 connections in all. A connection has 10 shells at
  most.
- The TypeScript and C# gateways offer no key exchange that withstands a quantum
  computer, since their SSH libraries have none. The C# one exchanges keys over
  P-384 and P-256 only.
- The C# gateway speaks `aes256-gcm@openssh.com` and no other cipher. Its SSH
  library has no strict key exchange, and with AES-GCM none is needed: the cipher
  checks every packet together with a count of its own, which begins with the
  first one that is encrypted. Clients without it do not get in: OpenSSH before
  6.2, PuTTY before 0.78, Paramiko before 3.5.
- A terminal is taken to have at most 1,000 columns and 1,000 rows, whatever its
  client says when it asks for one or when its window changes. The number of
  pixels is not used.
- Nothing is compressed: one packet of a compressed stream can be a thousand times
  as long as it came. A client that insists on compression does not get in.
- Set environment variables before starting each shell. Across all shells on
  one connection, the gateway allows 32 startup variables and 1,024 bytes
  of names and values. Repeated names count each time. Exceeding either
  limit during startup closes the connection.
- Once a shell starts, the gateway rejects changes to its environment. The
  shell stays open with its original terminal settings. A later shell can
  still use the remaining allowance on the same connection.
- A log line has no whole fingerprint, only its first 32 characters.
- The server allows each gateway 100 key lookups a second and answers 429 beyond
  that. The gateway treats 429 and an unreachable server as "cannot check at the
  moment", never as a known key.
- What the server sends is terminal data for the gateway. Names of sessions and
  subjects are shown without control characters.

## Audit

`ssh_key.add`, `ssh_key.remove`, `gateway.login`, `gateway.refused` and
`gateway.closed`, each with gateway, fingerprint, address, and subject where one
is known, and the reason for a refusal. A pass never appears in any log.
`gateway.login` is written at the doors `sessions` and `open`, which `act` tells
apart; `gateway.closed` only when the server ends a connection because of its key.
A request with a pass away from the doors is `no_door`, and nothing it says is
written down. The words for each reason are those of the corpora.
A whole fingerprint looks like a secret to provide-telemetry, which writes `***`
for it: a log holds its first 32 characters after `SHA256:` and `...`, the audit
chain all of it.

## What goes

- `auth.upstream_proxy_secret`, `auth.require_upstream_proxy_secret`.
- The `identity` control frame with its schema, builders, parser, signature and
  their corpora, in every language and in `docs/protocol-matrix.md`.
- `AuthorizedKeysFileResolver`, `NullResolver`, `SSHKeyResolver`,
  `ResolvedIdentity`, and the options `--authorized-keys`,
  `--require-authorized-keys`, `--allow-unauthenticated-ssh`, `--ssh-port` and
  `--server-key` of `uterm listen`, which is a telnet gateway alone and has to be
  told where to listen (`--port`, not 0).
- With them `SshWsGateway`, the class behind those options: without a resolver it
  could only let everybody in. `uterm gateway` is the one way in over SSH.
- What read the identity frame: `parse_identity_frame`, `presence_from_identity`,
  `identity_as_principal` and `identity_signature_payload`.

What stays is `fingerprint_from_openssh_blob`: a fingerprint is not an identity.

## How it is held together

- Shared corpora, generated from Python: `gatewaypass` (valid passes and every
  way to spoil one, with a fixed clock and fixed test keys), `sshkeys` (key lines
  taken and refused, fingerprints), `gatewaylogin` (callers times doors, roles,
  tenants, idle and expired keys, `allow_admin`), `configschema`.
- Every gateway against every server, in the live matrix: known key, unknown
  key, second key of two, removal during a session, a pass used twice, a pass
  for another server.
- Fuzz targets for the pass and for the key line. The verifier, the key store
  and the rules for roles are on each language's mutation perimeter.

## Not chosen

- **A shared secret.** Whoever reads the server's configuration could then speak
  for every gateway, and one gateway for another.
- **The gateway names the person.** One broken gateway would be everybody.
- **A switch that makes the check optional.** It would be off where it matters.
- **Keys in a file at the gateway.** They would outlive the accounts, and each
  gateway would have its own truth.
- **Ed25519 for the pass.** Not every platform library has it; all have P-256.
