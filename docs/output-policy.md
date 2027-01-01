# Redacting terminal output on hosted servers

Python, Rust, TypeScript (Node), Go and C# use the same `[governance]` settings. To mask common credentials in viewer output with the built-in rules, add this to `server.toml` and restart the server.

```toml
[governance]
output_policy = "default"
```

`off` is the default setting. It leaves ordinary viewer output unchanged. `default` applies the built-in rules without making a network request. `webhook` lets an operator service choose rules for a reader. Input approval and fan-out use a separate webhook and remain independently configurable.

The Go CLI constructs the output gate automatically. When embedding Go with a custom hub, pass the result of `server.NewOutputPolicyGate(cfg, guard, now)` in `hub.TermHubConfig.OutputPolicyGate`. Server startup refuses a requested policy if that hub has no active gate.

## Asking an operator service

```toml
[governance]
output_policy = "webhook"
output_policy_webhook_url = "https://policy.example/output"
output_policy_webhook_timeout_s = 2.0
```

Use HTTPS. The URL validator permits HTTP for loopback development, subject to the server's outbound access restrictions. Supply `output_policy_webhook_secret` through protected configuration to sign requests and require signed responses. Without a key, the endpoint can answer without signing. An empty key is invalid. Configure the URL and key only in webhook mode. The timeout defaults to two seconds and must be positive and at most 60 seconds.

The server posts a JSON question with `action` set to `get_redaction_rules`, `worker_id` and the reader's server role. Depending on the caller, `client_id`, `tenant_id`, `session_tenant_id` and `metadata` can be absent or null. Node uses the worker and role for these decisions. Treat caller metadata as private. The output decision request does not include terminal text.

Return HTTP 200 with the complete set of rules to use. For example, this answer masks a decimal job number.

```json
{"rules":[{"pattern":"job=[0-9]+","replacement":"job=[hidden]"}]}
```

- A valid answer replaces the built-in rules. An explicit `{"rules":[]}` permits unmasked output.
- An unreachable endpoint, timeout, invalid required signature, missing `rules` or any invalid rule applies the built-in rules for that decision. Custom patterns will not be applied during an outage.
- Send up to 32 rules. Each pattern contains 1–256 ASCII characters. Use letters, digits, spaces, `_`, `:`, `@`, `/`, `=`, `-`, escaped dot, `\d`, `\w`, `\s`, `[0-9]` or `[A-Za-z0-9]`. Only the final element can take `+`. Use explicit classes for consistent ASCII matching across runtimes. Unicode membership in shorthand classes varies by regular-expression engine.
- A replacement is 1–64 printable ASCII characters. Omitting it uses `[REDACTED]`.

## How often the server asks

Each hosted webhook gate caches up to 256 decisions, including pending requests. It keys them by the complete serialized output question, so differences in any field sent to the webhook separate the decisions. Identical concurrent requests share a single lookup. Successful answers and fallback rules both expire one second after the lookup completes. A busy terminal therefore avoids waiting on the same slow endpoint for each frame, and policy changes can take up to one second to appear. If all slots are occupied by pending requests, a new question uses built-in rules instead of starting another request.

Live broadcast can already group viewers by role and prepare one payload for that role. Node's question contains only worker and role information about the reader. Treat broadcast decisions as role-level decisions. Do not use a webhook as a per-person authorization boundary. The cache is local to one gate and does not affect input approval.

## Limits

Redaction is a best-effort filter on text the hub presents to a reader. A credential split across writes, wrapped in terminal controls or outside the configured patterns can remain visible. Do not rely on this setting to protect stored data, the program's own output or an attachment connected directly to its local socket. Review [recording and screen retention](operations/recording-data-handling.md) separately. Cloudflare Worker deployments have their own configuration.

The five ports run [the same rule and fallback examples](../packages/provide-uterm-ts/testdata/output_policy.json). The configuration cases are in [the server schema corpus](../packages/provide-uterm-ts/testdata/configschema_golden.json).
