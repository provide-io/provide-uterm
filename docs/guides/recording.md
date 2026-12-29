# Record a terminal and review what changed

Use Replay to see the output that preceded a failure. When recording is enabled, the server can save both activity and snapshots of the terminal. Replay lets you inspect those screens without running the commands again.

[![Replay shows the recorded color pattern with 324 color values](../images/watch-recording.png)](https://uterm.io/?demo=recording#recordings)
[Watch · Recording a color test · 0:48](https://uterm.io/?demo=recording#recordings) — At 0:33 compare the saved color pattern with the live output. The walkthrough uses a local PTY. The steps below use the demo shell.

## Try it on a local demo

1. Start with the [Python quick start](../../README.md#quick-start). Use a private test environment. Recording can save input and screen contents as plaintext. Check [access, retention and redaction](../operations/recording-data-handling.md) first.
2. Stop the test server. Add the following table to `demo.toml`. This enables recording by default for sessions on that server. Use it only with this single demo shell.

```toml
[recording]
enabled_by_default = true
screen_interval_s = 0.25
```

3. Start the server again and [reopen the dashboard](dashboard.md). Confirm the session is recording before sending commands.
4. In **Operate**, send `/help\r` and then `/status\r` as separate commands. Wait for each response.
5. Select **View replay**. Step through the saved screens until the command list appears. Return to the first event and choose **Play** to see the changes in order. Return to the dashboard and choose **Operate** to resume live work.
6. Stop the demo server, remove the recording settings and handle the saved files according to your retention policy. Disabling recording leaves existing files on disk.

## Why are some screens missing?

An event can record activity without a screen. In Python the default interval is zero, so an unattended streaming session can yield very little screen history. A positive interval samples changed screens and increases storage use. [Review the sampling rules](../operations/recording-data-handling.md#screen-history).

```mermaid
flowchart LR
    A["Running terminal"] -->|"Recorded activity"| B["Event history"]
    A -->|"Sampled changes"| C["Saved screens"]
    B --> D["Replay timeline"]
    C --> D
```

[![btop shows a file transfer and process activity in the live terminal](../images/watch-replay.png)](https://uterm.io/?demo=replay#recordings)
[Watch · btop and Replay · 1:36](https://uterm.io/?demo=replay#recordings) — Watch the live transfers, then find the gzip command in a separate recording. At 1:12 a saved screen shows the command that created the archive.

[Inspect the saved history](https://uterm.io/demos/replay/#history) · [Compare with a desktop recording](vnc.md#try-a-desktop-session)

[Compare recording stores](../operations/recording-store-parity.md) · [Recreate the library examples](../../demo/recording/README.md) · [Documentation](../README.md)
