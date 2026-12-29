# Three desktops, ten views

Open `index.html` from the extracted kit. The presentation runs offline. It simulates the layout and release jobs without connecting to a server or sending keystrokes. The MP4 in the kit records this rehearsal.

1. Start with the nested desktop. Ask how many different computers the audience sees. Choose **Split inward** repeatedly. Ten panes still follow just three sources.
2. Pause the animation and pick a repeated view. A source keeps its code and color. The pane number identifies the view. The white outline marks local selection. It says nothing about who owns remote input.
3. Choose **Incident drill**. Publishing is waiting. Find the timed-out test in either #2 or #5, retry it once and watch both views of V2 recover. The point is to avoid retrying the same job twice.
4. Leave the drill and expand **Save individual GIFs** to download a loop. See [the comparison](comparison.md) for the session and participant design rationale.

## Rebuild

From the uTerm checkout, use Python with Pillow (tested with 13.0.0) and Pandoc. In the kit, substitute `source` for `demo/nautilus`. The optional check also needs the uTerm Python package.

```sh
PYTHON=python3 bash demo/nautilus/build.sh /tmp/nautilus
python3 demo/nautilus/check_render.py /tmp/nautilus
```

The build creates HTML, a contact sheet, 24 original 3.2-second loops and three 25.6-second reels. The reels use the same frame schedule. Independent live terminals can drift. The PDF and screen recording are separate exports.

## Use in a terminal

Run this inside a uTerm ushell with access to the generated files. Use reel-2 and reel-3 for the other two sessions.

```text
render --loop --cols 96 --rows 30 file:///tmp/nautilus/gifs/reel-1.gif
```

## Record a live lab

The repository recorder places each terminal in a separate browser desktop and mirrors those desktops through VNC. Use only in an isolated lab with the demo dependencies and authorized input control. The recorder starts a test server on all interfaces. An input-mode rejection stops capture. The offline exercise does not test live control.

```sh
uv run python scripts/record_uterm_vnc_panels_demo.py --gifs /tmp/nautilus/gifs/reel-{1,2,3}.gif --splits 4
```
