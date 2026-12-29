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

## Compare a recovery across three live terminals

Use the native Panels page to see whether a gateway recovered before its worker. The example needs three existing terminal sources. Open Panels with `?term=edge,queue,monitor`, replacing those names with your worker IDs in gateway, worker, observer order.

1. Choose **Layouts**, paste [incident.json](incident.json) into the editor and select **Apply**. This reconnects panes. The language labels are examples you supply. Select a label to correct it. Each label is public to anyone you share the layout with.
2. Choose **Record** before the event and **Stop** after recovery. The toolbar reports connected panes, elapsed time and estimated sample storage. The tab samples visible terminal text and VNC images twice per second for up to 3 minutes or 32 MiB of sample data. It omits terminal styling, audio and offscreen history. Only record screens you have permission to capture.
3. Scrub the top slider to move every pane together. Drag a pane’s own slider to pause playback and inspect that pane independently. Compare the first healthy gateway response with the queue depth at the same instant. A pane’s **Live** button restores input there. The toolbar’s **Live** restores all panes. Live sessions continue during review.
4. Use **Tour** to focus each pane for 3.5 seconds. Press Escape to return to the whole view. **Clear**, a layout change or a page reload discards the in-memory replay.

To reuse the view, enter a layout name and choose **Save locally**. To share, copy the JSON. It includes the split tree, public labels and one-based source positions. The recipient supplies their own connections in the same order. Use `"pane": "vnc"` to bind a desktop from the separate VNC pool. Close empty placeholders before saving. Layouts support up to 24 panes and 12 split levels.

### Reproduce the browser check

From the repository root with npm dependencies and Playwright Chromium installed, run the following commands. The check uses the built UI with fixture WebSockets and a synthetic canvas. It exercises replay and split behavior without a running gateway or VNC server.

```sh
npm run build:frontend
python3 demo/nautilus/check_director.py /tmp/director.png
```

## The three burrito incident

Mina orders one burrito. The database commits, the reply disappears, and two retries later the kitchen has three orders. Mina and Jo find the first commit in the same terminal without fighting over scrollback.

**Try it with another person.** Open the same terminal in Panels with two distinct participants on a server that supplies DeckMux presence and a personal ID. In the first view, choose **Share view** and scroll back. In the second, choose the person in the menu.

- **Jump** visits their location once. Read at your own pace while they move on.
- **Follow** tracks their position. Scroll, click or type in the terminal to resume independent navigation. **Unfollow** also works. Following ends your own outgoing share.
- **Stop sharing** withdraws your position. Participants still have their terminal history. A disconnect resets the controls.

Panels sends the visible range and history length while sharing. It sends no text or keyboard input as part of the location update. This shares a position in terminal scrollback, not a file location or a VNC pointer. Different history lengths and line wrapping can shift the match. A viewer following the bottom stays at the live edge. The location belongs to the participant, so use distinct accounts for two people. These controls do not change who can type.

### Render the captioned walkthrough

Run at the repository root with the Python package, Playwright Chromium, npm dependencies and FFmpeg installed. Omit the output path to run just the assertions.

```sh
npm run build:frontend
python3 demo/nautilus/lunch.py /tmp/three-burritos.mp4
```

The script renders two browser frames with the built Panels application. It uses the Python DeckMux presence service and two real in-memory SQLite runs. Playwright stands in for the network. The participants, lost receipts, prices and health checks are scripted. The film holds frames for reading and includes burned-in captions. A WebVTT sidecar carries the same narrative for accessible playback. The demo does not exercise a deployed server, a live payment processor or VNC.
