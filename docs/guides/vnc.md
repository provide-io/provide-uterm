# Remote desktops over VNC

## How the desktop reaches your browser

The Python server bridges **two connections**. Your browser only needs to
reach uterm. The uterm server needs network access to the desktop’s VNC port.
The desktop runs the apps and sends screen updates using the Remote Framebuffer
protocol (RFB).

```mermaid
flowchart TB
    B["Browser · noVNC"]
    U["uterm · Python relay"]
    D["Desktop host · VNC server"]
    B <-->|"1 · Binary WebSocket carrying RFB"| U
    U <-->|"2 · RFB over TCP or TLS"| D
```

1. **Browser to uterm.** The console opens a dedicated WebSocket. An HTTPS
   page uses `wss://`, and an HTTP page uses `ws://`. The URL identifies the
   worker, the active control lease (called a `hijack` in the API), and the desktop target.
2. **uterm to desktop.** The server looks up `target_id` in its configured
   graphical targets, then opens the upstream socket. In the [lab configuration](../../scripts/uterm-server.vnc-lab.example.toml),
   `lab-vnc-plain` uses TCP port 5900 and `lab-vnc-tls` starts TLS on port 5901.
   Encryption on this connection is configured separately from browser WSS.

The desktop has its own stream. It does not use the terminal WebSocket,
the HTTP inspection channel, or a separate `uterm tunnel` command.

## What happens when you click?

```mermaid
sequenceDiagram
    participant B as Browser
    participant U as uterm relay
    participant D as VNC desktop
    B->>U: Open WebSocket with worker, lease and target IDs
    U->>U: Check identity, role and lease ownership
    alt Access denied
        U-->>B: Close WebSocket (1008)
    else Access granted
        U->>D: Connect to registered target
        B->>U: Request screen update
        U->>D: Forward RFB request
        D-->>U: Updated screen regions
        U-->>B: Binary WebSocket frames
        B->>U: Pointer click
        U->>U: Check input policy
        alt Input allowed
            U->>D: Forward click
            D-->>U: Screen changes
            U-->>B: Redraw affected pixels
        else Input denied
            U->>U: Drop click
        end
    end
```

An operator or admin needs an active lease for the session. A terminal viewer
role alone cannot open the relay. The input filter checks keyboard, pointer,
and clipboard events. Screen updates can continue when input is blocked.

<details>
<summary>WebSocket route and implementation</summary>

```text
/worker/{worker_id}/hijack/{hijack_id}/gui/vnc?target_id={target_id}
```

Follow the [browser URL builder](../../packages/provide-uterm-frontend/src/vnc-url.ts),
[relay route](../../packages/provide-uterm-server/src/provide/uterm/server/bridge/routes/ws_gui_vnc.py),
[target connection](../../packages/provide-uterm-server/src/provide/uterm/server/vnc_upstream.py),
and [RFB input filter](../../packages/provide-uterm/src/provide/uterm/vnc/rfb_filter.py).
The relay reports close code `1013` if the upstream connection is unavailable.

</details>

## Try a desktop session

The default demo shell has no desktop attached. Start a VNC server and
register it as an `rfb` target before opening the console for that session.

[![The VNC desktop shows a checklist with one task in each column](../images/watch-board-review.png)](https://uterm.io/?demo=board-review#recordings)
[Watch · VNC task review · 0:38](https://uterm.io/?demo=board-review#recordings) — Follow a task from the agent to the operator. At 0:25 the browser recording shows the board again. This is a video of the desktop, separate from terminal Replay.

- [Run the Docker lab](../../docker/vnc-lab/README.md) and [inspect the example targets](../../scripts/uterm-server.vnc-lab.example.toml).
- [Compare VNC relay support by server](../security-language-parity.md#human-vnc-relay).
- Watch [drawing with a mouse](https://uterm.io/features/graphical/#drawing), [a control handoff](https://uterm.io/features/graphical/#handoff), or [nested desktops](https://uterm.io/features/graphical/#nested). These recordings use scripted actions on real desktops.

[Watch the VNC lab](https://uterm.io/features/graphical/) · [Reproduce a desktop recording](../../demo/vnc-lab/README.md)

[Documentation by task](../README.md) · [Compare servers](../protocol-matrix.md)
