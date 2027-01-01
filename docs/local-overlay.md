# Prompt for one key on a local terminal

Use a local overlay to ask the person at the attached terminal for one key.
Your application chooses what it means. The prompt, the input and the result
stay on the local machine. With a [persistent worker](persistent-worker.md#ask-the-attached-person-for-a-key),
call the host prompt method and let `uterm attach` handle the overlay.
For a custom terminal UI, use the primitives below. The program and remote viewers keep running.

| SDK | Constructor | Read and repaint |
| --- | --- | --- |
| Rust | `provide_uterm::overlay::LocalOverlay::new(prompt, cols)?` | `draw()`, `feed(&[u8])`, `cancel()`, `restore(&str)` |
| Python | `provide.uterm.overlay.LocalOverlay(prompt, cols)` with the `emulator` extra | `draw()`, `feed(bytes)`, `cancel()`, `restore(str)` |
| TypeScript | `new LocalOverlay(prompt, cols)` from `provide-uterm-ts/overlay` | `draw()`, `feed(Uint8Array)`, `cancel()`, `restore(string)` |
| Go | `overlay.NewLocalOverlay(prompt, cols)` from the Go module's `overlay` package | `Draw()`, `Feed([]byte)`, `Cancel()`, `Restore(string)` |
| C# | `new Provide.Uterm.Overlay.LocalOverlay(prompt, cols)` | `Draw()`, `Feed(ReadOnlySpan<byte>)`, `Cancel()`, `Restore(string)` |

Pass a visible, single-line label and the current width in columns, from 2
through 2048. The label must leave the last column free. Constructors reject
control and zero-width characters. Use plain text and avoid combining marks.

## Local event loop

1. Give the prompt exclusive access to the local input reader. Save the
   terminal settings, enable raw input and bracketed paste, and write the
   result of `draw()` to the **local display only**. It draws the top row
   in reverse video. Keep processing program output in a local emulator
   without painting over the prompt.
2. Feed each local read to the same instance. A pending result needs more
   bytes. A key result contains one positive-width Unicode scalar. A cancelled
   result ends the prompt without a key. Rust returns `OverlayEvent::Pending`,
   `Key(char)` or `Cancelled`. Other ports return `kind` and `key` (`Kind` and
   `Key` in C# and Go), with lowercase kinds `pending`, `key`, `cancelled`.
3. Consume the entire read, including any bytes after the key. Never forward
   those bytes to the program, hub or a log. Set a deadline. Call `cancel()`
   on timeout, EOF or disconnect.
4. On every exit path, including exceptions, write the result of
   `restore(currentRepaint)` locally and restore the terminal settings.
   Use a complete trusted VT repaint from the current emulator, including
   cursor and modes. The library returns that repaint once. It has no copy
   of the program screen. Serialize the repaint with resuming live output.

For example, this Python function runs inside an attachment that already
manages terminal modes, enforces read deadlines and updates its emulator.

```python
from provide.uterm.overlay import LocalOverlay


def ask(read_local, write_local, current_repaint, cols):
    overlay = LocalOverlay("Continue? [y/n]", cols)
    try:
        write_local(overlay.draw())
        while chunk := read_local():
            event = overlay.feed(chunk)
            if event.kind != "pending":
                return event.key
        overlay.cancel()
        return None
    finally:
        write_local(overlay.restore(current_repaint()))
```

## Input boundaries

The parser handles split UTF-8 and seven-bit VT sequences. A lone Escape
awaits more input or explicit cancellation. CSI, SS3, X10 mouse reports,
control strings and bracketed paste cancel the prompt. A paste starting
with `ESC [ 200 ~` stays pending through its closing `ESC [ 201 ~`, even
across reads. It cannot supply a key. Without bracketed paste, pasted text
can look identical to typing.

After a timeout, malformed sequence or interruption mid-frame, discard
input through a known boundary before enabling forwarding again. If the
boundary is uncertain, detach. This also applies when a read ends in a
partial second event after the selected key.

The [shared byte cases](../spec/local_overlay.json) exercise all five SDKs.
