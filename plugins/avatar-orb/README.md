# Avatar-Orb

Self-authored real-time diffusion avatar + local ReverbTTS voice plugin for Ponderer.

## Highlights

- **Any-form diffusion avatar (`SD-Turbo` FP16)**: The buddy can freely morph into a creature, anime scientist, crystal ball, floating lips, dancer, or anything else via `avatar_set_form`.
- **VRAM-safe multi-GPU placement**: Selects the target GPU by name substring (default `"2070"`) or highest free VRAM (`"auto"`), checks `min_free_vram_mib` before loading, and keeps the CLIP text encoder on CPU so UNet + VAE fit comfortably in ~1.9 GiB VRAM.
- **Dual-Anchor living loops**: Generates crisp anchor keyframes + CLIP-interpolated morphs and anchors every frame back to the keyframe so living motion (`breathe`, `shimmer`, `float`, `groove`, `talk`) never deep-fries.
- **Burst + Loop or Always Live**: Default `burst_loop` uses 0% GPU while idling and smoothly modulates frames on speech; `always_live` streams continuous 1-step diffusion frames.
- **Local ReverbTTS voice sync**: `avatar_speak` synthesizes audio via `/run/user/1000/reverb-tts/tts.sock`, drives the avatar with a 20 FPS normalized RMS envelope, and returns an `audio/wav` media payload for inline playback in Ponderer chat.
- **Network streamable**: Exposes `/`, `/stream.mjpeg`, `/frame.jpg`, `/frame.png?transparent=1`, `/state`, `/health`, `POST /form`, and `POST /speak` (bind `0.0.0.0:8791` to stream to a MacBook over LAN/Tailscale).

## Enabling in Ponderer

Ponderer discovers runtime plugins in `plugins/` beside the running executable
(`target/release/plugins/` when using `cargo run --release`), or in
`PONDERER_PLUGIN_DIR`:

```bash
mkdir -p target/release/plugins
ln -sfn "$(pwd)/plugins/avatar-orb" target/release/plugins/avatar-orb
```

Then restart Ponderer, open **Settings → Avatar**, enable **Avatar-Orb**, and
click **Save & apply**.

## Running Tests

```bash
PYTHONPATH=plugins/avatar-orb:plugins/sdk/python \
  plugins/avatar-orb/.venv/bin/python -m unittest discover -s plugins/avatar-orb/tests -v
```
