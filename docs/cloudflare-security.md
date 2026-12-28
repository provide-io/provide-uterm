# Cloudflare Worker browser request checks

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

The [HTTP dispatcher](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/api/http_routes/_dispatch.py)
checks `POST`, `PUT`, `PATCH` and `DELETE` before dispatch. A cross-site
classification returns HTTP 403 with `cross_site_blocked`.

- With `Sec-Fetch-Site` present and nonempty, the guard checks for `cross-site`.
- Otherwise, it checks `Origin`. A value of `null` or a network location
  different from the request URL's host and port triggers refusal.
- With neither signal the guard makes no cross-site refusal. Authentication,
  session access and lease validation remain separate checks.

The [request JSON reader](../packages/provide-uterm-cloudflare/src/provide/uterm/cloudflare/do/session_runtime/io.py)
checks for `application/json` in the content type. Missing or non-JSON types,
empty bodies, malformed JSON and non-object JSON yield an empty dictionary.
Each handler determines how to treat missing fields. Sending input through
the [lease API](protocol-matrix.md#hijack-control) also requires the current
lease identifier.

## Verification

Run the [dispatcher tests](../packages/provide-uterm-cloudflare/tests/test_http_routes_csrf.py)
after [setting up the Worker tests](TESTING.md#running-tests).

```bash
uv run --frozen --package provide-uterm-cloudflare --extra dev pytest -q packages/provide-uterm-cloudflare/tests/test_http_routes_csrf.py
```

Those tests exercise the application guard with local requests. They do not
inspect the Access policy or cookie attributes of a deployed Worker.
