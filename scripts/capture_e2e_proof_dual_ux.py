import secrets
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from playwright.sync_api import BrowserContext, sync_playwright

from provide.uterm.server.models import AuthConfig


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


def _sign_in(context: BrowserContext, base_url: str, principal: str, role: str) -> None:
    """Name the person of this context. In cookies: a page's WebSocket sends no header of its own."""
    auth = AuthConfig()
    context.add_cookies(
        [
            {"name": auth.principal_cookie, "value": principal, "url": base_url},
            {"name": auth.role_cookie, "value": role, "url": base_url},
        ]
    )


def run_proof():
    print("\n--- FINAL DUAL-UX E2E PROOF ---\n")

    fleet_port, port = _free_port(), _free_port()
    base_url = f"http://127.0.0.1:{port}"

    # 1. Start Mock External Management Tier
    fleet_code = f"""
from fastapi import FastAPI, Request
import uvicorn
app = FastAPI()
@app.post("/policy")
async def policy(request: Request):
    data = await request.json()
    cmd = data.get("data", "")
    if "rm -rf" in cmd:
        return {{"action": "hold", "request_id": "proof-123", "timeout_s": 60}}
    return {{"action": "allow"}}
uvicorn.run(app, port={fleet_port})
"""
    directory = tempfile.TemporaryDirectory(prefix="uterm-dual-ux-")
    mock_fleet_path = Path(directory.name) / "mock_fleet.py"
    proof_config_path = Path(directory.name) / "proof-ux.toml"

    with mock_fleet_path.open("w") as f:
        f.write(fleet_code)

    fleet_proc = subprocess.Popen(
        [sys.executable, str(mock_fleet_path)], stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT
    )
    time.sleep(2)

    # 2. Setup Server Config
    # Two people, so each browser says who it is. On loopback, with nothing in
    # front of it, this server believes whoever connects.
    config_content = f"""
[server]
host = "127.0.0.1"
port = {port}
public_base_url = "{base_url}"
[auth]
mode = "header"
header_mode_acknowledged = true
worker_bearer_token = "{secrets.token_urlsafe(32)}"
[governance]
policy_webhook_url = "http://127.0.0.1:{fleet_port}/policy"
[[sessions]]
session_id = "proof-session"
display_name = "Dual UX Proof"
connector_type = "shell"
visibility = "public"
"""
    with proof_config_path.open("w") as f:
        f.write(config_content)

    server_proc = subprocess.Popen(
        ["uv", "run", "uterm", "server", "--config", str(proof_config_path)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.STDOUT,
    )
    time.sleep(5)

    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)

            # The request is announced once, to who is connected by then.
            adm_context = browser.new_context()
            _sign_in(adm_context, base_url, "admin-bob", "admin")
            adm_page = adm_context.new_page()
            adm_page.goto(f"{base_url}/app/operator/proof-session")
            adm_page.wait_for_timeout(5000)

            # --- SCENARIO 1: OPERATOR VIEW (Status Bar) ---
            print("[*] Testing Operator View (Status Bar)...")
            op_context = browser.new_context()
            _sign_in(op_context, base_url, "operator-alice", "operator")
            op_page = op_context.new_page()
            op_page.goto(f"{base_url}/app/operator/proof-session")
            op_page.wait_for_timeout(5000)  # Wait for terminal load

            input_sel = "input.hijack-input-field"
            op_page.wait_for_selector(input_sel)
            op_page.fill(input_sel, "rm -rf /")
            op_page.keyboard.press("Enter")
            op_page.wait_for_timeout(3000)

            # Check for Status Bar
            if op_page.query_selector(".hijack-approval-statusbar"):
                print("[+] SUCCESS: Operator sees Status Bar.")
            else:
                print("[-] FAIL: Status Bar not found for Operator.")
            op_page.screenshot(path="proof_op_statusbar.png")

            # --- SCENARIO 2: ADMIN VIEW (Modal) ---
            print("[*] Testing Admin View (Modal)...")
            # Modal should be visible automatically because there is a pending request
            if adm_page.query_selector(".hijack-approval-modal"):
                print("[+] SUCCESS: Admin sees Modal.")
                if adm_page.query_selector(".hijack-btn-approve"):
                    print("[+] SUCCESS: Admin sees Approve/Reject buttons.")
                else:
                    print("[-] FAIL: Admin buttons missing from Modal.")
            else:
                print("[-] FAIL: Modal not found for Admin.")
            adm_page.screenshot(path="proof_admin_modal.png")

            # --- RESOLUTION ---
            print("[*] Admin click Reject...")
            adm_page.click(".hijack-btn-reject")
            adm_page.wait_for_timeout(2000)

            if not adm_page.query_selector(".hijack-approval-modal"):
                print("[+] SUCCESS: Modal dismissed after resolution.")

            if not op_page.query_selector(".hijack-approval-statusbar"):
                print("[+] SUCCESS: Status Bar dismissed for Operator.")

            browser.close()
    finally:
        server_proc.terminate()
        fleet_proc.terminate()
        directory.cleanup()
        print("\n--- PROOF COMPLETE ---\n")


if __name__ == "__main__":
    from dev_token_isolation import isolate_dev_token

    isolate_dev_token()
    run_proof()
