# Open the local dashboard

Use this helper only with your own loopback server on a trusted machine. It reads the private administrator credential created at startup. It signs in once and uses a temporary browser profile. Opening the dashboard directly in a fresh browser can return HTTP 401.

After [starting the server](../../README.md#quick-start), save the following as `dashboard.py` in the checkout. If you set `UTERM_DEV_TOKEN_PATH`, use the same file here.

```python
from pathlib import Path
from playwright.sync_api import sync_playwright

url = "http://127.0.0.1:8780/app/"
token = (Path.home() / ".cache/uterm/dev_token").read_text().strip()
with sync_playwright() as runtime:
    browser = runtime.chromium.launch(headless=False)
    context = browser.new_context()
    response = context.request.get(
        url,
        headers={"Authorization": f"Bearer {token}"},
        max_redirects=0,
    )
    if response.status != 200:
        raise SystemExit(f"Dashboard returned HTTP {response.status}. Check the server and token file.")
    page = context.new_page()
    page.goto(url)
    page.wait_for_event("close", timeout=0)
```

In a second terminal at the repository root, run `uv run --no-sync python dashboard.py`.

1. Select **Operate** beside **uterm demo shell**. Wait for **Connected**.
2. Enter `/help\r` in **Send keys**. Type the backslash and the letter `r` to send a carriage return. Press **Enter**. Look for `/status` in the command list.
3. Try `/status\r`. This shell handles built-in commands in memory. For operating system commands, [use a PTY](sessions.md#choose-a-connector).
4. Close Chromium and press **Ctrl+C** in the server terminal. If you restart the server, rerun the helper to sign in with the new credential.

If the helper fails, check the server port and the token path. If the page is blank after a frontend rebuild, restart the server so it loads the new asset filenames. Keep the token out of URLs and screenshots. [See the same example with downloadable files](https://uterm.io/get-started/).

[Documentation by task](../README.md) · [Compare servers](../protocol-matrix.md)
