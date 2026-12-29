# Image Assets

The [project README](../../README.md) displays the [uterm banner](uterm-banner.png). The website maintains its own assets.

## Source of truth

- `uterm-banner.png`: original full-size banner (1254 x 1254).

## Generated size ladder

Use these square variants for icons/thumbnails:

- `uterm-logo-128.png`
- `uterm-logo-256.png`
- `uterm-logo-512.png`
- `uterm-logo-1024.png`

## Regeneration workflow

Regenerate all derived sizes from the banner source:

```bash
bash scripts/generate_image_assets.sh
```

The script is cross-platform:

- macOS: uses `sips`
- Linux: uses ImageMagick (`magick` or `convert`)

If you replace the source banner, rerun the script and commit the updated outputs in this directory.

## Recording previews

The six `watch-*.png` files are stills from the development recordings in
[site-uterm-io](https://github.com/provide-io/site-uterm-io/tree/b474aa5).
Each image and its caption link to the matching walkthrough. Regenerate them
from a built site with its demo assets synced. Run this from the uTerm checkout
with `SITE` set to the site checkout.

```bash
for frame in pam:24 board-review:25 agent-review:17 five-servers:24 recording:33 replay:22; do
    clip=${frame%:*}
    case "$clip" in
        recording|replay) source_file="$SITE/static/demo-assets/$clip/demo.mp4" ;;
        *) source_file="$SITE/static/recordings/$clip.mp4" ;;
    esac
    ffmpeg -loglevel error -y -ss "${frame#*:}" -i "$source_file" \
        -frames:v 1 -vf scale=960:-1 -compression_level 9 "docs/images/watch-$clip.png"
done
```

When a recording changes, check the timestamp, caption and alternative text in
the corresponding [guide](../README.md) before updating its preview.
