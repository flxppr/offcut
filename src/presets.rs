//! The ready-made things in the library.
use crate::model::*;

/// Contrast, saturation, warmth, tint, shadow colour, highlight colour, fade.
pub const FILTERS: [(&str, [f32; 11]); 24] = [
    ("Fresh", [0.08, 0.15, -0.15, -0.1, 0.0, 0.02, 0.03, 0.0, 0.02, 0.02, 0.05]),
    ("Vivid", [0.15, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Sunny", [0.1, 0.15, 0.45, 0.0, 0.03, 0.01, -0.02, 0.05, 0.03, -0.04, 0.0]),
    ("Golden hour", [0.05, 0.1, 0.8, 0.1, 0.06, 0.0, -0.05, 0.08, 0.03, -0.08, 0.1]),
    ("Peach", [-0.05, -0.05, 0.4, 0.25, 0.06, 0.02, 0.02, 0.05, 0.01, 0.0, 0.25]),
    ("Rose", [0.0, -0.1, 0.1, 0.6, 0.05, -0.01, 0.04, 0.05, 0.0, 0.02, 0.2]),
    ("Candy", [0.0, 0.35, 0.0, 0.35, 0.05, 0.0, 0.08, 0.04, 0.0, 0.05, 0.1]),
    ("Lavender", [-0.05, -0.15, -0.2, 0.5, 0.04, 0.0, 0.1, 0.03, 0.0, 0.06, 0.2]),
    ("Teal orange", [0.15, 0.1, 0.0, 0.0, -0.08, 0.02, 0.1, 0.1, 0.03, -0.08, 0.0]),
    ("Blockbuster", [0.3, -0.1, 0.0, 0.0, -0.06, 0.03, 0.07, 0.06, 0.03, -0.04, 0.0]),
    ("Moody", [0.2, -0.35, -0.15, 0.0, -0.02, 0.0, 0.03, 0.0, 0.0, 0.0, 0.2]),
    ("Forest", [0.1, -0.1, 0.0, -0.5, -0.02, 0.04, 0.0, 0.02, 0.02, -0.04, 0.1]),
    ("Arctic", [0.05, -0.25, -0.7, 0.0, -0.02, 0.02, 0.08, 0.0, 0.02, 0.05, 0.05]),
    ("Midnight", [0.2, -0.3, -0.8, 0.1, -0.06, -0.02, 0.14, -0.1, -0.05, 0.05, 0.0]),
    ("Cyber", [0.25, 0.3, -0.2, 0.5, -0.05, -0.02, 0.2, 0.15, -0.05, 0.1, 0.0]),
    ("Toxic", [0.2, -0.4, 0.0, -0.9, -0.05, 0.1, -0.03, -0.05, 0.08, -0.05, 0.0]),
    ("Film", [0.08, -0.12, 0.15, -0.05, 0.02, 0.03, 0.04, 0.04, 0.02, -0.04, 0.35]),
    ("Faded", [-0.2, -0.3, 0.1, 0.0, 0.03, 0.03, 0.04, 0.0, 0.0, 0.0, 0.6]),
    ("Instant", [0.0, -0.15, 0.3, 0.1, 0.03, 0.03, 0.08, 0.05, 0.04, -0.06, 0.4]),
    ("Seventies", [0.0, -0.1, 0.6, -0.1, 0.1, 0.03, -0.02, 0.03, 0.03, -0.1, 0.4]),
    ("Sepia", [0.0, -1.0, 0.0, 0.0, 0.09, 0.02, -0.08, 0.1, 0.04, -0.09, 0.15]),
    ("Mono", [0.1, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Noir", [0.55, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Silver", [-0.05, -1.0, -0.1, 0.0, 0.0, 0.0, 0.02, 0.0, 0.0, 0.02, 0.35]),
];

/// (name, share of the clip, speed).
pub const SPEED_CURVES: [(&str, &[(f64, f64)]); 6] = [
    ("Montage", &[(0.0, 0.8), (0.35, 0.8), (0.5, 4.0), (0.65, 0.8), (1.0, 0.8)]),
    ("Hero", &[(0.0, 1.0), (0.2, 3.0), (0.4, 0.4), (0.6, 0.4), (0.8, 3.0), (1.0, 1.0)]),
    ("Bullet", &[(0.0, 4.0), (0.35, 4.0), (0.5, 0.4), (0.65, 4.0), (1.0, 4.0)]),
    ("Jump cut", &[(0.0, 1.0), (0.3, 1.0), (0.4, 5.0), (0.6, 5.0), (0.7, 1.0), (1.0, 1.0)]),
    ("Flash in", &[(0.0, 5.0), (0.4, 5.0), (0.6, 1.0), (1.0, 1.0)]),
    ("Flash out", &[(0.0, 1.0), (0.4, 1.0), (0.6, 5.0), (1.0, 5.0)]),
];

/// A speed curve to start drawing from.
pub const CUSTOM_SPEED: [(f64, f64); 5] = [(0.0, 1.0), (0.25, 1.0), (0.5, 1.0), (0.75, 1.0), (1.0, 1.0)];

/// Gives a clip a speed curve that still plays the same piece of the file.
pub fn curve_speed(c: &mut Clip, points: &[(f64, f64)], frame: f64) {
    let piece = c.speed.travelled(c.dur);
    let shape = |dur: f64| Anim { base: 1.0, keys: points.iter().map(|&(u, v)| Key { t: u * dur, v, ease: Ease::Smooth }).collect() };
    // The average speed of a ramp depends a little on how finely it is cut up, so close in on it.
    let mut dur = c.dur;
    for _ in 0..6 {
        dur *= piece / shape(dur).travelled(dur);
    }
    // Rounded down, so it never runs past the end of the file.
    let dur = ((dur / frame + 1e-6).floor() * frame).max(frame);
    c.speed = shape(dur);
    let k = dur / c.dur;
    c.dur = dur;
    c.stretch_keys(k);
}

/// (name, a font to use if it is installed, the look).
pub fn text_styles() -> Vec<(&'static str, &'static str, Text)> {
    const WHITE: [u8; 4] = [255; 4];
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    let plain = Text { shadow: false, ..Default::default() };
    let rgb = |r, g, b| [r, g, b, 255];
    let glow = |color, glow_color| Text { color, glow: 0.35, glow_color, ..plain.clone() };
    let boxed = |color, back, back_round| Text { color, back: Some(back), back_round, ..plain.clone() };
    let lined = |color, outline_color, outline| Text { color, outline_color, outline, ..plain.clone() };
    let shaded = |color, c2| Text { color, color2: Some(c2), ..Text::default() };
    vec![
        ("Plain", "Arial Bold", plain.clone()),
        ("Shadow", "Arial Bold", Text::default()),
        ("Outline", "Arial Black", lined(WHITE, BLACK, 7.0)),
        ("Headline", "Impact", lined(rgb(255, 226, 40), BLACK, 8.0)),
        ("Caption", "Arial Bold", boxed(WHITE, [0, 0, 0, 190], 0.25)),
        ("Label", "Arial Bold", boxed(BLACK, WHITE, 0.4)),
        ("Marker", "Segoe Print Bold", boxed(BLACK, rgb(255, 230, 60), 0.0)),
        ("Alert", "Impact", boxed(WHITE, rgb(214, 32, 44), 0.1)),
        ("Neon pink", "Segoe UI Bold", glow(rgb(255, 235, 250), rgb(255, 40, 170))),
        ("Neon blue", "Segoe UI Bold", glow(rgb(230, 250, 255), rgb(20, 130, 255))),
        ("Neon green", "Consolas Bold", glow(rgb(225, 255, 225), rgb(30, 240, 90))),
        ("Gold", "Georgia Bold", shaded(rgb(255, 240, 170), rgb(196, 128, 22))),
        ("Sunset", "Arial Black", shaded(rgb(255, 214, 92), rgb(240, 62, 120))),
        ("Ice", "Arial Black", shaded(WHITE, rgb(70, 160, 240))),
        ("Comic", "Comic Sans MS Bold", lined(rgb(255, 238, 70), rgb(30, 70, 200), 9.0)),
        ("Elegant", "Georgia Italic", Text { spacing: 6.0, ..plain.clone() }),
        ("Typed", "Consolas", Text { spacing: 2.0, color: rgb(140, 255, 170), ..plain.clone() }),
        ("Wide", "Segoe UI Light", Text { spacing: 24.0, ..plain }),
    ]
}

/// (name, what it is).
pub fn fills() -> Vec<(&'static str, Fill)> {
    let c = |v: u32| [(v >> 16) as u8, (v >> 8) as u8, v as u8, 255];
    let back = |name, a, b| (name, Fill { top: c(a), bottom: c(b), aspect: None });
    vec![
        back("Black", 0, 0),
        back("White", 0xFFFFFF, 0xFFFFFF),
        back("Dusk", 0x2B1B4D, 0xE0607E),
        back("Sea", 0x0B3954, 0x45B7C9),
        back("Sand", 0xF6E3C5, 0xD9A066),
        back("Mint", 0xD8F3DC, 0x52B788),
        back("Cherry", 0x8E1B3A, 0xF25C54),
        back("Slate", 0x3A4252, 0x15181F),
    ]
}
/// (name, width over height, how round the corners are).
pub const SHAPES: [(&str, f32, f32); 5] = [("Square", 1.0, 0.0), ("Rounded", 1.6, 0.25), ("Circle", 1.0, 1.0), ("Pill", 3.0, 1.0), ("Line", 14.0, 0.0)];

/// Single emoji, so every one is a single drawing in the font.
pub const STICKERS: &str = "😀😂🤣😊😍🥰😘😜🤪😎🤩🥳😏😢😭😤😡🤬😱😨🤯😳🥵🥶😴🤔🤫🤭🙄😬🤐🤢🤮🤧😷🤒🤠😈👿💀👻👽🤖💩🤡🙈🙉🙊\
👍👎👌✌🤞🤟🤘🤙👈👉👆👇✋👋👏🙌🙏💪👀👄💋🧠❤🧡💛💚💙💜🖤🤍💔💕💖💘💯💢💥💫💦💨💣💬💭💤\
⭐🌟✨⚡🔥🌈☀🌙☁❄⛄🌊🌸🌹🌻🌴🍀🍁🍕🍔🍟🌮🍣🍩🍪🎂🍫🍿🍺🍷☕🍎🍓🍉🍌🍑🥑\
🐶🐱🐭🐰🦊🐻🐼🐯🦁🐸🐵🐔🐧🦄🐝🦋🐢🐍🐙🦀🐬🦈🐳\
⚽🏀🏈🎾🎮🎲🎯🏆🥇🎸🎧🎤🎬📷📱💻⏰💡💰💵💎🔑🔒🎁🎈🎉🎊👑💍👟🚗🚀⛵🏠🗽\
✅❌❓❗⚠🚫🔴🟠🟡🟢🔵🟣⚫⚪➡⬅⬆⬇🔄▶⏸🔔🔊🏁📌📍";

/// The pictures on the library's tiles: 0 is Akihabara at night, 1 the sea by day.
pub fn sample(n: u8) -> (u32, u32, Vec<u8>) {
    let (w, h) = (192, 108);
    // Akihabara Electric Town at night, by Phineyes, Wikimedia Commons, CC0 1.0;
    // cropped to 16:9 and reduced to raw RGBA.
    if n == 0 {
        return (w as u32, h as u32, include_bytes!("akihabara.rgba").to_vec());
    }
    let mix = |a: [f32; 3], b: [f32; 3], k: f32| std::array::from_fn::<f32, 3, _>(|i| a[i] + (b[i] - a[i]) * k.clamp(0.0, 1.0));
    let mut out = Vec::with_capacity(w * h * 4);
    for py in 0..h {
        for px in 0..w {
            let (x, y) = (px as f32 / w as f32, py as f32 / h as f32);
            let hill = |at: f32, tall: f32, f: f32, shift: f32| at - tall * ((x * f + shift).sin() * 0.6 + (x * f * 2.3 + shift).sin() * 0.4);
            let disc = |cx: f32, cy: f32, r: f32| ((r - ((x - cx) * 16.0 / 9.0).hypot(y - cy)) * h as f32).clamp(0.0, 1.0);
            let c = if n == 0 {
                let mut c = mix([0.20, 0.24, 0.52], [0.98, 0.62, 0.36], y / 0.62);
                c = mix(c, [1.0, 0.93, 0.66], disc(0.64, 0.46, 0.15));
                c = mix(c, [0.36, 0.28, 0.46], (y - hill(0.58, 0.10, 7.0, 0.6)) * 60.0);
                c = mix(c, [0.20, 0.34, 0.24], (y - hill(0.74, 0.07, 9.0, 2.0)) * 60.0);
                c = mix(c, [0.86, 0.22, 0.20], disc(0.28, 0.74, 0.085));
                mix(c, [0.94, 0.76, 0.62], disc(0.28, 0.58, 0.055))
            } else {
                let mut c = mix([0.30, 0.62, 0.92], [0.82, 0.93, 0.98], y / 0.5);
                c = mix(c, [1.0, 1.0, 1.0], disc(0.28, 0.2, 0.07).max(disc(0.36, 0.17, 0.09)).max(disc(0.45, 0.21, 0.06)));
                c = mix(c, mix([0.10, 0.48, 0.66], [0.16, 0.66, 0.68], (y - 0.5) * 3.0), (y - 0.5) * 200.0);
                c = mix(c, [0.96, 0.86, 0.64], (y - hill(0.82, 0.03, 5.0, 1.0)) * 60.0);
                mix(c, [0.97, 0.45, 0.25], disc(0.72, 0.5, 0.1) * if y < 0.5 { 1.0 } else { 0.0 })
            };
            out.extend(c.map(|v| (v * 255.0) as u8));
            out.push(255);
        }
    }
    (w as u32, h as u32, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_presets_play_the_same_piece() {
        for (name, points) in SPEED_CURVES {
            let mut c = Clip::new(1, Source::Media(1), 0.0, 6.0);
            curve_speed(&mut c, points, 1.0 / 30.0);
            let piece = c.speed.travelled(c.dur);
            assert!(piece <= 6.0 + 1e-6 && piece > 5.6, "{name} plays {piece} of 6 seconds");
        }
    }

    #[test]
    fn a_drawn_speed_curve_can_be_read_back() {
        let mut c = Clip::new(1, Source::Media(1), 0.0, 6.0);
        let points = [(0.0, 1.0), (0.3, 0.5), (0.6, 4.0), (1.0, 2.0)];
        curve_speed(&mut c, &points, 1.0 / 30.0);
        for (a, b) in c.speed_points().iter().zip(points) {
            assert!((a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 1e-9);
        }
        // A piece cut out of it starts and ends where it was cut.
        c.trim_left(1.5);
        let p = c.speed_points();
        assert!(p[0].0 == 0.0 && p.last().unwrap().0 == 1.0 && p.windows(2).all(|w| w[0].0 < w[1].0));
    }
}
