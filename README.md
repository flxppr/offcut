# Offcut

A small, fast video editor in Rust. One 11 MB program, no account, no cloud, no AI, nothing to upsell.

![Offcut](docs/screenshot.png)

## What it does

- **Familiar:** the panels, names and shortcuts are where CapCut users expect them, magnetic main track included
- **CapCut projects:** on the start screen, or Menu, Open from CapCut. Cuts, keyframes, text, speed, crops and colours come along; what does not is listed
- **Cutting:** as many tracks as you like, split, trim, ripple delete, snapping, groups, markers, splitting at scene cuts, freeze frame, reverse, swap a clip's file, copy a clip's look, undo
- **Effects:** 47 of them, from glitch and VHS to light leaks and kaleidoscope, up to four on a clip
- **Filters:** 24 looks, color tables (.cube), sliders for everything from exposure to hue, curves, color wheels, and one color at a time
- **Transitions:** 47, from the button on every cut, between two videos or two halves of one; drag their end to make them longer
- **Keyframes:** press K, move the playhead, change something; for place, size, sound, speed, effects, filters, colours, crop and masks. Drag the diamonds to retime them, right-click them to copy them or for bounce and spring, or draw the curve yourself. Motion blur smears whatever moves
- **Animation:** ways in, ways out and loops for anything on screen
- **Text:** 18 styles with glow, outline, shading and boxes, any installed font, curved text, typewriter, word by word, karaoke, SRT captions in and out
- **Auto captions:** transcribe the speech on the timeline into timed, restyleable text, on your own machine (needs Python with `faster-whisper`)
- **Stickers:** emoji in colour, shapes and backgrounds
- **Sound:** 20 sound effects, 11 voice changers, noise removal, loudness, recording, fades and volume you drag on the timeline, music that gets out of the way, beat marks, and cutting a clip on every beat
- **Speed:** from 0.05× to 100×, with ready-made curves, ones you draw, and smooth slow motion
- **Picture:** handles to size and turn things right on the picture, motion tracking, green screen, six masks, crop, stretching, 14 blend modes, stabilizing, adjustment layers, blurred backgrounds
- **Export:** MP4 or MOV up to 4K and 60 fps, in H.264, HEVC or AV1, on the graphics card where there is one, GIF, MP3 or a single frame. The export window matches CapCut's, with a cover you can set
- **Themes:** Dark, Light and a true-black AMOLED, in Menu, Theme; your pick is kept

Every tile in the library is drawn by the code that draws your video. Point at one to see it move.

## Run it

You need [Rust](https://rustup.rs) 1.95 or newer and [FFmpeg](https://ffmpeg.org) 7 or newer (`winget install ffmpeg`). Auto captions additionally needs Python with [`faster-whisper`](https://github.com/SYSTRAN/faster-whisper) (`pip install faster-whisper`); everything else works without it.

```sh
cargo run --release
```

Drop files on the window, double-click one to put it on the timeline, and press Space.
The keyboard button at the top lists the shortcuts.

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

## Credits

The Akihabara sample picture on the library tiles is "Sotokanda, Akihabara Electric Town at night" by Phineyes, from [Wikimedia Commons](https://commons.wikimedia.org/w/index.php?curid=144975426), released under [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/).

## License

[MIT](LICENSE)
