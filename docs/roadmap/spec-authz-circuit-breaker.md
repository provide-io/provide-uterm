# Authorization caching and upstream availability

**Proposal** · [Roadmap](README.md)

The [Python key resolver](../../packages/provide-uterm-server/src/provide/uterm/server/jwks.py)
caches signing keys and limits upstream refreshes. A cached key does not grant a session permission.

The original proposal suggested a short-lived cache for validated tokens and a
circuit breaker for repeated provider failures. Before choosing either, measure
provider calls and define how expiry, revocation and tenant changes affect every
cached decision. Verify that an unavailable provider cannot expand access.
