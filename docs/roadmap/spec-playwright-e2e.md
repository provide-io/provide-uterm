# Playwright browser testing

**Implemented** · [Roadmap](README.md)

[Browser tests](../../packages/provide-uterm/tests/playwright/) run in
[continuous integration](../../.github/workflows/ci.yml). The original proposal
to introduce Playwright is complete. Extend the existing suites for new
session, terminal and approval behavior.

See the [testing guide](../TESTING.md) for running checks. A test against a
hosted server establishes behavior for that backend. Worker tests have their
own runtime and [support boundaries](../cloudflare-divergence-matrix.md).
