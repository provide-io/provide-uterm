# Testing guide

Run commands from the repository root. The [CI workflow](../.github/workflows/ci.yml)
splits checks by package. Use the [protocol matrix](protocol-matrix.md) and
[live conformance guide](../conformance/live/README.md) when a change spans backends.

## Running tests

Install dependencies and build the local UI for the browser tests.

```bash
uv sync --frozen --group dev
npm ci
npm run build:frontend
uv run playwright install chromium
```

For the Cloudflare vendor guard, prepare the flat dependency tree with
`bash .ci/vendor_cf_worker.sh`. See the [Worker prerequisites](../packages/provide-uterm-cloudflare/README.md).

```bash
uv run python scripts/run_pytest_gate.py -q
```

The [root pytest settings](../pyproject.toml) select the core and Cloudflare
test directories and exclude the `docker` marker. This can include slow,
browser and memory tests. The [wrapper](../scripts/run_pytest_gate.py) limits
xdist workers. It defaults to one worker or half the CPUs with `--no-cov`.
An explicit `-m` replaces the default marker expression.

## Coverage

Run the core coverage gate from the package directory using uv. The
[package configuration](../packages/provide-uterm/pyproject.toml) resolves
`src/provide/uterm` relative to that directory, measures branches and requires
100% coverage. It excludes `playwright`, `memray`, `slow` and `docker`.
Root collection alone does not run this coverage gate.

```bash
uv run --directory packages/provide-uterm pytest -q tests
```

Use the relevant package checks for changes outside core.

```bash
uv run pytest -q packages/provide-uterm-server/tests/ --timeout=60 --timeout-method=thread
uv run --directory packages/provide-uterm-client pytest -q tests -m "not go_interop"
uv run pytest -q packages/provide-uterm-annotation/tests/
uv run --frozen --package provide-uterm-cloudflare --extra dev pytest -q packages/provide-uterm-cloudflare/tests
```

## Playwright tests

For a focused run of the [browser tests](../packages/provide-uterm/tests/playwright/),
select the marker explicitly. The multi-backend CI matrix separately runs
against Python, Go and C#.

```bash
uv run pytest packages/provide-uterm/tests/playwright/ -m "playwright and not docker" --no-cov
```

## Memory profiling

On a supported host, run the [Memray tests](../packages/provide-uterm/tests/memray/)
without coverage instrumentation. The second command inspects one output file.

```bash
uv run pytest packages/provide-uterm/tests/memray/ -m memray -v --tb=short --no-cov
uv run python -m memray stats packages/provide-uterm/memray-output/ansi_stress.bin
```

The [allocation helper](../packages/provide-uterm/tests/memray/conftest.py)
allows 15% above the baseline by default. A missing baseline skips comparison.
`MEMRAY_UPDATE_BASELINE=1` lets the fixture persist newly collected missing
entries. Review changes to [baselines.json](../packages/provide-uterm/tests/memray/baselines.json)
separately from ordinary regression checks.

The `memory-regression` and `performance-smoke` jobs run on the daily
07:00 UTC schedule or [manual dispatch](https://github.com/provide-io/provide-uterm/actions/workflows/ci.yml).
The memory job uploads `memray-output` artifacts with a 30-day retention period.

## Mutation testing

The [mutation gate](../scripts/run_mutation_gate.py) exercises source mutations.
Running `pytest -m mutant` alone selects marked tests without generating mutations.
Start with changed files, then omit `--changed-only` for the full perimeter.

```bash
uv run python scripts/run_mutation_gate.py --changed-only --min-mutation-score 100
uv run python scripts/run_mutation_gate.py --min-mutation-score 100
```

See `[tool.mutmut]` in [pyproject.toml](../pyproject.toml) for source paths
and test selection. A change to mutation infrastructure can require a wider run.

## Static protocol checks

```bash
npm run lint:ws-json
uv run python scripts/check_docs_accuracy.py
```

The framing check covers terminal/control WebSocket paths. See the
[control channel](ARCHITECTURE.md#2-inline-terminal-control) and the
[binary tunnel format](protocol-matrix.md#wire-format).
