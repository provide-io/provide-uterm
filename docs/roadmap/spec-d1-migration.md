# Worker storage and D1

**Superseded** · [Roadmap](README.md)

The original proposal assumed that moving session records from Workers KV to
D1 would coordinate ownership changes. Both [Workers](../cloudflare-divergence-matrix.md)
now use a Durable Object per session. See the [backpressure decision](../decisions/ard-cloudflare-backpressure.md)
for an example of state managed by that object.

There is no migration scheduled by this proposal. Any future database design
should identify the records that need cross-session queries and distinguish
them from the live state owned by each Durable Object.
