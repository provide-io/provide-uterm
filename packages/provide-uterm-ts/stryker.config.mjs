//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// StrykerJS configuration for a curated mutation-testing perimeter.
//
// Why a perimeter instead of `src/**/*.ts`: this package is ~47k LOC with a
// vitest suite already held at 100% line/branch coverage. Coverage proves a
// line executed, not that a test asserts on its result. Mutating all ~47k
// lines would take many hours per run and mostly scores glue/plumbing code
// that isn't security- or correctness-critical. Instead we mirror the
// Python (mutmut, root MUTATION_PATTERNS.md) and Go (gremlins,
// provide-uterm-go/ci/mutation_gate.py) ports: enumerate only the files
// where a silently-wrong mutation is dangerous or expensive --- security
// surfaces, wire-format/state-machine code, and boundary arithmetic. See
// the perimeter rationale in this package's mutation report (reported back
// to the requester) for the file-by-file "why".
export default {
  packageManager: "npm",
  testRunner: "vitest",
  // "json" gives a full, machine-readable survivor list — the clear-text
  // reporter truncates its per-mutant diffs on a run this size, which is what
  // let one undocumented survivor (validators.ts, a second location) hide
  // behind a documented one at another line in the same file during review.
  reporters: ["html", "json", "clear-text", "progress"],
  htmlReporter: {
    fileName: "reports/mutation/mutation.html",
  },
  jsonReporter: {
    fileName: "reports/mutation/mutation.json",
  },

  // Perimeter: egress/CIDR + webhook-destination guards, the hub state
  // store, the hosted-server bootstrap factory, server-config schema +
  // validators + posture/security-headers resolution, and the rate
  // limiter's boundary arithmetic, the audit chain, the patterns of callers, what the Cloudflare
  // Worker lets in, up to where it sends webhooks, who a request to the server is from, the built-in
  // shell, the pictures it reads, and the masking and annotation rules that
  // protect secrets in recorded output. Excludes anything needing a real
  // WebSocket/PTY/child-process (transports, connectors, the actual hub
  // wiring beyond the store) --- matching why Python/Go exclude live-I/O
  // code from their perimeters; that code is exercised by integration/e2e
  // tests, not unit-level mutation testing.
  mutate: [
    "src/annotation/detector.ts",
    "src/annotation/masking.ts",
    "src/annotation/models.ts",
    "src/annotation/rules.ts",
    "src/annotation/streaming.ts",
    "src/audit/chain.ts",
    "src/audit/startup.ts",
    "src/audit/writer.ts",
    "src/cloudflare/assets.ts",
    "src/cloudflare/body.ts",
    "src/cloudflare/event-routes.ts",
    "src/cloudflare/fleet.ts",
    "src/cloudflare/flow-control.ts",
    "src/cloudflare/global-access.ts",
    "src/cloudflare/guest.ts",
    "src/cloudflare/hijack-routes.ts",
    "src/cloudflare/http.ts",
    "src/cloudflare/invitations.ts",
    "src/cloudflare/jwt-verify.ts",
    "src/cloudflare/jwt.ts",
    "src/cloudflare/kept-output.ts",
    "src/cloudflare/numbers.ts",
    "src/cloudflare/outbound.ts",
    "src/cloudflare/outsiders.ts",
    "src/cloudflare/pages.ts",
    "src/cloudflare/pam-events.ts",
    "src/cloudflare/principal.ts",
    "src/cloudflare/profiles.ts",
    "src/cloudflare/registry.ts",
    "src/cloudflare/resume-token.ts",
    "src/cloudflare/session-access.ts",
    "src/cloudflare/session-auth.ts",
    "src/cloudflare/session-entry.ts",
    "src/cloudflare/session-fetch.ts",
    "src/cloudflare/session-id.ts",
    "src/cloudflare/session-internal.ts",
    "src/cloudflare/session-messages.ts",
    "src/cloudflare/session-questions.ts",
    "src/cloudflare/session-routes.ts",
    "src/cloudflare/session-runtime.ts",
    "src/cloudflare/session-shell.ts",
    "src/cloudflare/session-state.ts",
    "src/cloudflare/session-stub.ts",
    "src/cloudflare/shell-commands.ts",
    "src/cloudflare/shell-media.ts",
    "src/cloudflare/tunnel-routes.ts",
    "src/cloudflare/tunnel-socket.ts",
    "src/cloudflare/webhook-delivery.ts",
    "src/cloudflare/webhook-routes.ts",
    "src/cloudflare/wire.ts",
    "src/cloudflare/worker.ts",
    "src/cloudflare/withdrawal.ts",
    "src/control-channel/nesting.ts",
    "src/deckmux/service.ts",
    "src/egress/egress.ts",
    "src/egress/proxy-url.ts",
    "src/egress/webhook-url.ts",
    "src/hub/output-redaction.ts",
    "src/hub/screen-for-one.ts",
    "src/hub/store.ts",
    "src/mcp/authorization.ts",
    "src/patterns/bounded.ts",
    "src/patterns/characters.ts",
    "src/patterns/parser.ts",
    "src/patterns/source.ts",
    "src/patterns/steps.ts",
    "src/ratelimit/ratelimit.ts",
    "src/redaction/redaction.ts",
    "src/redaction/stream.ts",
    "src/render/bmp.ts",
    "src/render/codecs.ts",
    "src/render/jpeg.ts",
    "src/render/packing.ts",
    "src/render/picture.ts",
    "src/render/resample.ts",
    "src/render/tiff.ts",
    "src/render/webp.ts",
    "src/server/api-key-routes.ts",
    "src/server/audit-event.ts",
    "src/server/audit-log.ts",
    "src/server/authorization-service.ts",
    "src/server/authorization.ts",
    "src/server/background.ts",
    "src/server/bootstrap.ts",
    "src/server/config-guards.ts",
    "src/server/control-plane.ts",
    "src/server/operations.ts",
    "src/server/policy-role.ts",
    "src/server/request-auth.ts",
    "src/server/request-body.ts",
    "src/server/request-log.ts",
    "src/server/resume-store.ts",
    "src/server/session-sweeps.ts",
    "src/server/setting-support.ts",
    "src/server/ws/browser-outbox.ts",
    "src/server/ws/tunnel-socket.ts",
    "src/serverauth/api-keys.ts",
    "src/serverauth/dev-idp.ts",
    "src/serverauth/digests.ts",
    "src/serverauth/header-auth.ts",
    "src/serverauth/jwt.ts",
    "src/serverauth/principal.ts",
    "src/serverauth/public-key.ts",
    "src/serverauth/roles.ts",
    "src/serverauth/signature-key.ts",
    "src/serverauth/token-hash.ts",
    "src/serverauth/webhook-signing.ts",
    "src/serverconfig/defaults.ts",
    "src/serverconfig/gateways.ts",
    "src/serverconfig/loader.ts",
    "src/serverconfig/posture.ts",
    "src/serverconfig/profiles.ts",
    "src/serverconfig/schema-fields.ts",
    "src/serverconfig/schema.ts",
    "src/serverconfig/security-headers.ts",
    "src/serverconfig/server-defaults.ts",
    "src/serverconfig/validators.ts",
    "src/shell/cast.ts",
    "src/shell/connector.ts",
    "src/shell/dispatcher.ts",
    "src/shell/flags.ts",
    "src/shell/kept-screen.ts",
    "src/shell/line-buffer.ts",
    "src/shell/web.ts",
    "src/vnc/held-down.ts",
    "src/vnc/human-relay.ts",
  ],

  vitest: {
    // Every test, with what a thread lacks and some of them need.
    configFile: "vitest.mutation.config.ts",
  },

  // NOTE on the typescript-checker plugin: intentionally NOT enabled here.
  // This package pins `typescript@7.0.2`, which is the new Go-native
  // compiler ("tsgo") preview -- its npm package no longer exports the
  // classic Compiler API (`ts.createProgram`, `ts.transpileModule`,
  // `ts.parseConfigFileTextToJson`, etc; `require("typescript")` here
  // resolves only { version, versionMajorMinor }). Both
  // `@stryker-mutator/typescript-checker` (9.6.1) and even Stryker core's
  // own tsconfig-rewriting preprocessor hard-depend on that classic API and
  // crash (`ts.parseConfigFileTextToJson is not a function`) the moment a
  // real `tsconfig.json` is in the sandbox. Vitest itself doesn't need the
  // classic API either (it type-strips via esbuild/oxc), so the only
  // casualty is cheap pre-filtering of type-error mutants -- every mutant
  // still runs through the real vitest suite, which catches the same
  // survivors, just at test-run cost instead of a fast type-check. Revisit
  // once either typescript-checker ships tsgo support or the classic API
  // returns.
  tsconfigFile: "tsconfig.stryker-unused.json",

  // Every perimeter mutant must be attributable to a killing test; anything
  // ignored below (equivalent mutants) is enumerated with a one-line reason
  // in mutation_equivalents.toml, not silently dropped here.
  ignoreStatic: true,

  // Run every test that covers a mutant, also after the first has failed. With
  // Stryker's own stop at the first failure, vitest 4 ends the other files that
  // run, and the failure is lost with them: a mutant that several test files
  // cover comes back as survived although a test has failed for it.
  disableBail: true,

  // inPlace (mutate the working tree, restore afterwards) rather than Stryker's
  // default sandbox copy. The sandbox contains only this package, but
  // src/fanout/security-scenarios.test.ts loads the SHARED cross-language corpus
  // at <repo-root>/spec/fanout_security_scenarios.json, resolved four levels up
  // from import.meta.dirname. Inside the sandbox that path does not exist, the
  // dry run fails with ENOENT, and Stryker aborts before mutating anything
  // ("There were failed tests in the initial test run") — which is why this gate
  // had never completed a run. Stryker restores the files when it finishes; CI
  // runners are ephemeral, and a local interrupt is recoverable with `git
  // checkout`. Revisit if Stryker ever supports including paths above cwd.
  inPlace: true,
  concurrency: 4,
  // The baseline runs the full suite with per-test coverage on every shard.
  // Leave the timeout for individual mutations independent of suite size.
  dryRunTimeoutMinutes: 15,
  timeoutMS: 15000,
  timeoutFactor: 3,
};
