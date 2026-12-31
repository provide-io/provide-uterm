# Tunnel creation quotas

**Proposal** · [Roadmap](README.md)

The [tunnel protocol](../protocol/tunnels.md) documents registration and
message limits. This proposal concerns how often a caller can create tunnels
with `POST /api/tunnels`.

Define how to identify callers, how to scope quotas across tenants, and when a
quota resets. Decide between a token bucket and a fixed window. Test the
allowed request, an HTTP 429 response and recovery after the window in each
runtime that supports registration.
