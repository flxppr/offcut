# Offcut

A small, fast video editor in Rust. One 11 MB program, no account, no cloud, no AI, nothing to upsell.

![Offcut](docs/screenshot.png)

## What it does

- As many video and audio tracks as you like, with split, trim, ripple delete, snapping, copy and paste, and undo
- Keyframes for position, size, rotation, opacity and volume
- Text with any installed font, outline and shadow
- Transitions: crossfade, dip to black, wipe, slide, zoom
- Colour, blur, vignette, grain, colour split, crop, round corners, masks, blend modes and green screen
- Speed from 0.05× to 100×, or a curve that changes along the clip
- Reverse and stabilize
- Captions from an SRT file: drop it on the window
- Fades and mixed sound
- Beat marks: finds a song's beats so cuts snap to them
- Landscape, portrait and square, up to 4K and 60 fps
- H.264 and H.265 export, on the graphics card where there is one
- Autosave

## Run it

You need [Rust](https://rustup.rs) 1.95 or newer and [FFmpeg](https://ffmpeg.org) 7 or newer (`winget install ffmpeg`).

```sh
cargo run --release
```

Drop files on the window, double-click one to put it on the timeline, and press Space.
With nothing selected, the panel on the right lists the shortcuts.

To export without opening the window:

```sh
offcut --render project.offcut out.mp4
```

## How it works

FFmpeg decodes each clip and encodes the result. Everything in between happens here: `model.rs` works out what is on
screen at a given time, `render.rs` and `shader.wgsl` draw it on the graphics card, and `audio.rs` has FFmpeg mix the
sound. Preview and export share all of that, so what you see is what you get.

Project files are plain JSON.

## Working on it

```sh
cargo test
```

The export tests make real videos and check the pixels and the sound, so they need FFmpeg and a graphics card.

Debug builds can drive themselves, which is how the window gets tested. Put steps in a file (`src/robot.rs` lists them)
and point `OFFCUT_ROBOT` at it:

```
wait 2000
click 500 730
key S
shot after-split.png
quit
```

Offcut is written from scratch. It contains no code or assets from any other editor.

## License

[MIT](LICENSE)
