# Choose the right SSH workflow

Start with the person at the keyboard. Are they opening a new connection, joining a shared session, or already working on the host?

| Goal | Connection | Where the shell runs |
|---|---|---|
| [Use a remote host in a browser](#open-a-remote-shell) | Browser → uterm → SSH host | Remote host |
| [Join a session from an SSH client](#join-through-the-gateway) | SSH client → gateway → uterm | Existing session’s host or worker |
| [Follow an ordinary login](#follow-an-existing-login) | SSH client → host with PAM capture → uterm viewer | Login host |

## Open a remote shell

Choose the SSH connector when a browser user needs a shell on another machine. The hosted server opens the outbound SSH connection. A viewer who joins that session sees the same terminal output.

[Watch the SSH connector](https://uterm.io/demos/ssh/). The lab connects to a local SSH server that prints a scripted greeting and sample uptime. [See the recording setup](../../demo/ssh/README.md).

## Join through the gateway

Use this when a teammate already has an SSH client and wants to join a named uterm session. All five hosted servers support gateway login. The edge Workers do not.

1. **Gateway operator** — Run `uterm gateway init ./office` on the gateway host. Protect the private keys and share the host key fingerprint with users through a trusted channel.
2. **Server administrator** — Add the printed `[[auth.gateways]]` entry to the server configuration. Check that its ID is `office`. For a remote deployment, configure an explicit HTTPS `server.public_base_url` and persistent SQLite control plane. Restart the server with those settings.
3. **Gateway operator** — Run the command below on the gateway host, substituting the server URL and an approved listening address. The example listens on loopback for a local client.

```bash
uterm gateway run --server https://uterm.example.com --id office --keys ./office --bind 127.0.0.1 --port 2222
```

4. **Session user** — Sign in to the server and register your public key on `/app/ssh-keys`. Confirm that you have access to the intended session.
5. **Session user** — From the gateway machine, run `ssh -p 2222 build@127.0.0.1`. Verify the host fingerprint. Replace `build` with your session ID. The gateway identifies your key and the server checks your permissions.

[Configuration constraints](../decisions/ard-ssh-gateway-login.md#configuration) · [Gateway routes](../protocol/sessions.md#logging-in-through-an-ssh-gateway)

## Follow an existing login

Use PAM capture when someone logs in through the host’s normal SSH service. The host must already have the capture module configured. Confirm authorization, notice, retention and viewer access before collecting terminal output.

```mermaid
flowchart LR
    A["User’s SSH client"] <--> B["Login host · sshd and shell"]
    B -->|"Captured output"| C["Local capture socket"]
    C --> D["uterm capture session"]
    D --> E["Browser viewer"]
    D -->|"If enabled"| F["Recording store"]
```

The viewer follows the existing shell. Opening the viewer does not create a second SSH login. Live observation and saving history are separate choices.

[![SSH shell process 545 still responds while uterm is stopped](../images/watch-pam.png)](https://uterm.io/?demo=pam#recordings)
[Watch · SSH login and recovery · 0:42](https://uterm.io/?demo=pam#recordings) — At 0:24 the shell still answers while uterm is down. Compare its process ID before and after the restart.

[Step through the saved screens](https://uterm.io/features/pam/). This lab demonstrates recovery of a surviving process. It does not establish that all output during downtime was saved.

[Recording and Replay](recording.md) · [Capture and recovery protocol](../protocol/capture.md) · [Documentation](../README.md)
