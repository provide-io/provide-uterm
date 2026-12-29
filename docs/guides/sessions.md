# Share a terminal and hand back control

When a deployment stalls, a teammate can join your running terminal. Both of you see the same process and output.

1. Open a session in **View** to watch without typing. [Watch a viewer and an operator](https://uterm.io/demos/hijack/).
2. With input permission, choose **Operate**. In shared mode, coordinate who will type. The [presence demo](https://uterm.io/demos/deckmux/) shows how participants take turns.
3. When an automated worker must pause, an authorized operator can request exclusive control. The server grants a temporary lease, called a hijack in the API. Release it when the intervention ends so the worker can resume.
4. Check that new output appears before leaving the session. If the connection drops, [check the resumption rules](../protocol/sessions.md#session-resumption) before repeating a command.

A turn coordinates people. A lease enforces exclusive input. [Compare the two mechanisms](../protocol/sessions.md).

## Let an agent wait for review

In this example the agent releases its lease after asking for help. The operator takes a new lease on the same session and releases it after replying. Each participant waits for the server to grant control before typing.

```mermaid
flowchart LR
    A["Agent requests review"] -->|"Releases control"| B["Operator takes control and replies"]
    B -->|"Releases control"| C["Agent takes control and reads reply"]
```

[![The browser operator has exclusive control while the agent waits](../images/watch-agent-review.png)](https://uterm.io/?demo=agent-review#recordings)
[Watch · Agent handoff · 0:39](https://uterm.io/?demo=agent-review#recordings) — At 0:17 the operator types a reply. Watch for the agent to regain control and read that reply. Both scripted clients use one lab account.

[Inspect the handoff events](https://uterm.io/evidence/agent-review.json) · [Connect an agent](cli.md#connect-an-ai-agent)

## How a worker pauses and resumes

This example shows an administrator using the HTTP API. The paths below are relative to the session endpoint.

```mermaid
sequenceDiagram
    participant B as Browser (admin)
    participant H as TermHub
    participant W as Worker

    B->>H: POST /hijack/acquire
    H->>W: control: pause
    H-->>B: {ok: true, hijack_id}
    B->>H: POST /hijack/send {keys: "ls\r"}
    H->>W: input: "ls\r"
    W-->>H: terminal output
    H-->>B: terminal output
    B->>H: POST /hijack/release
    H->>W: control: resume
```

## Choose a connector

| Connector | What it does |
|-----------|-------------|
| `shell` | In-memory demo with built-in commands such as `/help` |
| `telnet` | Connect to a Telnet host |
| `ssh` | [Connect to an SSH host](ssh.md) |
| `websocket` | WebSocket upstream |
| `ushell` | Built-in commands for administrators. Only admins can create, view or join these sessions. |
| `pty` | [Run a local process](https://uterm.io/demos/pty/) in a pseudoterminal. An administrator sets the program and its environment. |
| `pty_capture` | Observe output from an existing terminal through a capture socket. |

See [how the recorder starts a PTY](../../scripts/demos/record_pty.py) and [what the browser displays](../../demo/pty/README.md). To review output after a command finishes, [record the session](recording.md).

[Documentation by task](../README.md) · [Compare servers](../protocol-matrix.md)
