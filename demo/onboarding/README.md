# From installation to a first session

[Play the terminal recording](terminal.cast) · [Installation options](../../README.md#installation) · [Build the browser assets](../../README.md#quick-start)

The recording installs the `provide-uterm-server[cli]` extra from locally built
Python wheels into a new virtual environment. To
watch it from the repository root, run `asciinema play demo/onboarding/terminal.cast`.

Watch the CLI check the installation, start a loopback server, and sign in with
a one-time link. The [onboarding check](../../scripts/check_onboarding.py)
requests the dashboard over HTTP and creates and reads back an in-memory shell
session. It reports HTTP status codes and the diagnostic names and outcomes.
The CLI link, cookie, development token, raw server logs and temporary paths
stay out of the recording. The labels `$PORT` and `$ORIGIN` stand for the
ephemeral port and its loopback URL.

## Try it interactively

After [installing the Python server and CLI](../../README.md#installation),
run these commands in a terminal.

```sh
uterm --version
uterm doctor --json
uterm server
```

In another terminal, run `uterm open` to sign in with your browser.
Use `uterm open --no-browser` if you want to open the link manually.
Keep that link private. Stop the server with **Ctrl+C**.

## Verify a build

From the checkout root, build the [web assets and Python environment](../../README.md#quick-start).
For the remaining runtimes, use the same builds as the browser tests.

```sh
for port in go csharp rust; do
  make -C "packages/provide-uterm-$port" build-server
done
uv run --frozen python scripts/check_onboarding.py
```

The check runs both `--version` and `-V` before starting each server. It verifies
the actual CLI output against the checkout version and expected language.
For TypeScript the installed command is `uterm-ts`. To verify all five local
executables without starting servers, run
`uv run --frozen python scripts/check_onboarding.py --versions-only`.

To test just one runtime, pass `--backend python`, `--backend rust`,
`--backend go`, `--backend csharp` or `--backend typescript`. Supply
`--cli PATH` with a single backend to exercise a specific installed command,
.NET assembly or Node module. Non-Python servers use the built frontend
directory by default and accept `--frontend-dir PATH` for another build.

Each run creates a temporary home, uses a fresh local server and removes both
after the check. The check exercises the CLI and HTTP responses. The separate
[browser tests](../../packages/provide-uterm/tests/playwright/) cover rendering
and interaction.

## Record another run

On a POSIX system, build the web assets first. Use an empty directory for the
wheels and a local uv cache with the locked dependencies available. The
[walkthrough](walkthrough.sh) installs offline and checks the installed
packages before exercising the Python CLI.

```sh
export ONBOARDING_WHEELS="$(mktemp -d)"
for package in provide-uterm provide-uterm-client provide-uterm-annotation provide-uterm-server; do
  uv build --offline --package "$package" --out-dir "$ONBOARDING_WHEELS"
done
asciinema rec --window-size 90x26 --title 'uTerm | Install to first session' \
  -c 'bash demo/onboarding/walkthrough.sh' onboarding.cast
```

Review the new recording before sharing it. A successful run ends with
`PASS` and confirmation that the temporary server stopped.
