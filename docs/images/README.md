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
