//! Turns a text clip into a picture.
use crate::model::Text;
use ab_glyph::{Font, FontArc, OutlineCurve, OutlinedGlyph, PxScale, ScaleFont, point};
use std::collections::HashMap;
use std::path::PathBuf;

/// The largest letters that get drawn, in pixels.
pub const LARGEST: f32 = 800.0;

/// Installed fonts as (name, file), sorted by name.
pub fn installed() -> Vec<(String, String)> {
    let mut dirs = vec![];
    if cfg!(windows) {
        dirs.extend(std::env::var_os("WINDIR").map(|d| PathBuf::from(d).join("Fonts")));
        dirs.extend(std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Microsoft/Windows/Fonts")));
    } else {
        dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts", "/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
        dirs.extend(std::env::var_os("HOME").map(|d| PathBuf::from(d).join(".local/share/fonts")));
    }
    let mut found = vec![];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ttf") || x.eq_ignore_ascii_case("otf"))
                && let Some(name) = std::fs::read(&p).ok().and_then(|d| full_name(&d)) {
                    found.push((name, p.to_string_lossy().into_owned()));
                }
        }
    }
    found.sort();
    found.dedup_by(|a, b| a.0 == b.0);
    found
}

fn full_name(data: &[u8]) -> Option<String> {
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    face.names().into_iter().find(|n| n.name_id == ttf_parser::name_id::FULL_NAME && n.is_unicode())?.to_string()
}

#[derive(Default)]
pub struct Fonts(HashMap<String, Option<FontArc>>);
impl Fonts {
    pub fn get(&mut self, file: &str) -> Option<FontArc> {
        let load = |f: &str| FontArc::try_from_vec(std::fs::read(f).ok()?).ok();
        if let Some(f) = self.0.entry(file.to_owned()).or_insert_with(|| load(file)) {
            return Some(f.clone());
        }
        // The font is not on this computer: use a common one, or whatever there is.
        const FALLBACKS: [&str; 4] = [
            "C:/Windows/Fonts/arialbd.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        ];
        let any = FALLBACKS.iter().find_map(|f| load(f)).or_else(|| installed().first().and_then(|f| load(&f.1)));
        self.0.insert(file.to_owned(), any.clone());
        any
    }

    /// Straight-alpha RGBA. `px` is how many pixels one canvas pixel becomes, only the first `letters` show, and
    /// those in `lit` light up.
    pub fn draw(&mut self, t: &Text, px: f32, letters: usize, lit: (usize, usize)) -> Option<(u32, u32, Vec<u8>)> {
        let (w, h, data) = self.flat(t, px, letters, lit)?;
        Some(if t.bend.abs() < 0.01 { (w, h, data) } else { bent(w, h, &data, t.bend) })
    }

    fn flat(&mut self, t: &Text, px: f32, letters: usize, lit: (usize, usize)) -> Option<(u32, u32, Vec<u8>)> {
        let font = self.get(&t.font)?;
        let size = (t.size * px).clamp(4.0, LARGEST);
        let font = font.as_scaled(PxScale::from(size));
        let outline = t.outline * px;
        let drop = if t.shadow { (size * 0.05).max(1.0) } else { 0.0 };
        let glow = t.glow * size * 0.5;
        let margin = if t.back.is_some() { size * 0.3 } else { 0.0 };
        // How much italics lean, and how much thicker bold is.
        let lean = if t.italic { 0.2 } else { 0.0 };
        let thick = if t.bold { size * 0.022 } else { 0.0 };
        let pad = (lean * size + thick).ceil() + outline.ceil() + drop.ceil() + (glow * 2.0).ceil() + margin.ceil() + 2.0;
        let spacing = t.spacing * px;
        let advance = |line: &str| {
            let mut w = 0.0;
            let mut prev = None;
            for ch in line.chars() {
                let id = font.glyph_id(ch);
                w += prev.map_or(0.0, |p| font.kern(p, id) + spacing) + font.h_advance(id);
                prev = Some(id);
            }
            w
        };
        let lines: Vec<&str> = t.content.split('\n').collect();
        let widths: Vec<f32> = lines.iter().map(|l| advance(l)).collect();
        let widest = widths.iter().copied().fold(1.0, f32::max);
        let step = (font.height() + font.line_gap()) * (1.0 + t.leading).max(0.2);
        let w = (widest + pad * 2.0).ceil().min(8192.0) as usize;
        let h = (font.height() + step * (lines.len() - 1) as f32 + pad * 2.0).ceil().min(8192.0) as usize;
        let mut ink = vec![0f32; w * h];
        let mut hot = if lit.1 > lit.0 { vec![0f32; w * h] } else { vec![] };
        let mut left = letters;
        for (i, line) in lines.iter().enumerate() {
            let mut x = pad + (widest - widths[i]) * (t.align as f32 + 1.0) / 2.0;
            let y = pad + step * i as f32 + font.ascent();
            let mut prev = None;
            for ch in line.chars() {
                if left == 0 {
                    break;
                }
                left -= 1;
                let nth = letters - left - 1;
                let id = font.glyph_id(ch);
                x += prev.map_or(0.0, |p| font.kern(p, id) + spacing);
                let glyph = id.with_scale_and_position(font.scale(), point(x, y));
                let shape = font.font.outline(id).map(|mut o| {
                    let slant = |p: &mut ab_glyph::Point| p.x += p.y * lean;
                    for c in &mut o.curves {
                        match c {
                            OutlineCurve::Line(a, b) => [a, b].into_iter().for_each(slant),
                            OutlineCurve::Quad(a, b, c) => [a, b, c].into_iter().for_each(slant),
                            OutlineCurve::Cubic(a, b, c, d) => [a, b, c, d].into_iter().for_each(slant),
                        }
                    }
                    let (top, bottom) = (o.bounds.min.y, o.bounds.max.y);
                    o.bounds.min.x += top.min(bottom) * lean;
                    o.bounds.max.x += top.max(bottom) * lean;
                    OutlinedGlyph::new(glyph, o, font.scale_factor())
                });
                if let Some(o) = shape {
                    let b = o.px_bounds();
                    o.draw(|gx, gy, c| {
                        let (px, py) = (gx as i32 + b.min.x as i32, gy as i32 + b.min.y as i32);
                        if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                            let i = py as usize * w + px as usize;
                            ink[i] = ink[i].max(c);
                            if (lit.0..lit.1).contains(&nth) {
                                hot[i] = hot[i].max(c);
                            }
                        }
                    });
                }
                if t.underline {
                    let (a, b) = (x as usize, ((x + font.h_advance(id) + spacing.max(0.0)).ceil() as usize).min(w));
                    let top = (y + size * 0.07) as usize;
                    for row in (top..top + (size * 0.055).ceil() as usize).filter(|r| *r < h) {
                        ink[row * w + a..row * w + b.max(a)].fill(1.0);
                        if (lit.0..lit.1).contains(&nth) {
                            hot[row * w + a..row * w + b.max(a)].fill(1.0);
                        }
                    }
                }
                x += font.h_advance(id);
                prev = Some(id);
            }
            left = left.saturating_sub(1); // the line break
        }
        if thick > 0.0 {
            ink = spread(&ink, w, h, thick);
            if !hot.is_empty() {
                hot = spread(&hot, w, h, thick);
            }
        }
        let fat = if outline >= 0.5 { spread(&ink, w, h, outline) } else { vec![] };
        let shine = if glow >= 0.5 { softened(if fat.is_empty() { &ink } else { &fat }, w, h, glow) } else { vec![] };
        let d = drop as usize;
        // The box hugs the text, inside what the outline, shadow and glow need.
        let inset = pad - margin;
        let (bw, bh) = (w as f32 - inset * 2.0, h as f32 - inset * 2.0);
        let round = t.back_round.clamp(0.0, 1.0) * bw.min(bh) / 2.0;
        let boxed = |x: usize, y: usize| {
            let dx = (x as f32 + 0.5 - w as f32 / 2.0).abs() - bw / 2.0 + round;
            let dy = (y as f32 + 0.5 - h as f32 / 2.0).abs() - bh / 2.0 + round;
            (round + 0.5 - dx.max(0.0).hypot(dy.max(0.0)) - dx.max(dy).min(0.0)).clamp(0.0, 1.0)
        };
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // How far down its own line this row is.
            let down = (((y as f32 - pad) % step) / font.height()).clamp(0.0, 1.0);
            let color = t.color2.map_or(t.color, |c2| std::array::from_fn(|k| (t.color[k] as f32 + (c2[k] as f32 - t.color[k] as f32) * down) as u8));
            for x in 0..w {
                let i = y * w + x;
                let mut px = [0f32; 4]; // premultiplied
                let mut over = |c: [u8; 4], cover: f32| {
                    let a = c[3] as f32 / 255.0 * cover;
                    for k in 0..3 {
                        px[k] = c[k] as f32 / 255.0 * a + px[k] * (1.0 - a);
                    }
                    px[3] = a + px[3] * (1.0 - a);
                };
                if let Some(c) = t.back.filter(|_| letters > 0) {
                    over(c, boxed(x, y));
                }
                if !shine.is_empty() {
                    over(t.glow_color, (shine[i] * 1.6).min(1.0));
                }
                if d > 0 && x >= d && y >= d {
                    let j = i - d * w - d;
                    over([0, 0, 0, 150], if fat.is_empty() { ink[j] } else { fat[j] });
                }
                if !fat.is_empty() {
                    over(t.outline_color, fat[i]);
                }
                over(if hot.get(i).is_some_and(|h| *h > 0.0) { t.lit_color } else { color }, ink[i]);
                let a = px[3];
                out.extend([0, 1, 2].map(|k| if a > 0.0 { (px[k] / a * 255.0).round() as u8 } else { 0 }));
                out.push((a * 255.0).round() as u8);
            }
        }
        Some((w as u32, h as u32, out))
    }
}

/// An emoji as straight-alpha RGBA, cut to what is drawn.
pub fn emoji(s: &str, px: f32) -> Option<(u32, u32, Vec<u8>)> {
    use vello_cpu::peniko::{Blob, FontData, ImageAlphaType};
    const FILES: [&str; 4] = [
        "C:/Windows/Fonts/seguiemj.ttf",
        "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
        "/usr/share/fonts/noto/NotoColorEmoji.ttf",
        "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
    ];
    static FONT: std::sync::OnceLock<Option<FontData>> = std::sync::OnceLock::new();
    let font = FONT.get_or_init(|| FILES.iter().find_map(|f| std::fs::read(f).ok()).map(|d| FontData::new(Blob::from(d), 0)));
    let font = font.as_ref()?;
    let id = ttf_parser::Face::parse(font.data.data(), 0).ok()?.glyph_index(s.chars().next()?)?;
    let px = px.clamp(8.0, 1200.0);
    let size = (px * 2.0).ceil() as u16;
    let mut ctx = vello_cpu::RenderContext::new(size, size);
    let mut res = vello_cpu::Resources::new();
    ctx.set_paint(vello_cpu::color::palette::css::BLACK);
    let glyph = vello_cpu::Glyph { id: id.0 as u32, x: px * 0.3, y: px * 1.4 };
    ctx.glyph_run(&mut res, font).font_size(px).hint(false).fill_glyphs(std::iter::once(glyph)).ok()?;
    let mut pixmap = vello_cpu::Pixmap::new(size, size);
    ctx.flush();
    ctx.render(&mut pixmap, &mut res);
    let (data, size) = (pixmap.take_rgba8(ImageAlphaType::Alpha), size as usize);
    let solid: Vec<(usize, usize)> = (0..size * size).filter(|i| data[i * 4 + 3] > 0).map(|i| (i % size, i / size)).collect();
    let (x0, x1) = (solid.iter().map(|p| p.0).min()?, solid.iter().map(|p| p.0).max()?);
    let (y0, y1) = (solid.iter().map(|p| p.1).min()?, solid.iter().map(|p| p.1).max()?);
    let cut = (y0..=y1).flat_map(|y| data[(y * size + x0) * 4..=(y * size + x1) * 4 + 3].iter().copied()).collect();
    Some(((x1 - x0 + 1) as u32, (y1 - y0 + 1) as u32, cut))
}

/// Bends a picture around a circle.
fn bent(w: u32, h: u32, data: &[u8], bend: f32) -> (u32, u32, Vec<u8>) {
    let (fw, fh) = (w as f32, h as f32);
    let around = (bend.abs().min(1.0) * 330.0).to_radians();
    let r = fw / around;
    // How far it reaches from the middle of the circle.
    let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for i in 0..=64 {
        let a = around * (i as f32 / 64.0 - 0.5);
        for far in [(r - fh / 2.0).max(0.0), r + fh / 2.0] {
            let (x, y) = (far * a.sin(), -far * a.cos());
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
    }
    let (ow, oh) = (((x1 - x0).ceil() as u32 + 2).min(8192), ((y1 - y0).ceil() as u32 + 2).min(8192));
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
            return [0.0; 4];
        }
        let p = &data[(y as usize * w as usize + x as usize) * 4..][..4];
        let a = p[3] as f32;
        [p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, a]
    };
    let mut out = Vec::with_capacity(ow as usize * oh as usize * 4);
    for j in 0..oh {
        for i in 0..ow {
            let x = x0 - 1.0 + i as f32 + 0.5;
            let down = j as f32 + 0.5;
            let y = if bend > 0.0 { y0 - 1.0 + down } else { y1 + 1.0 - down };
            let a = x.atan2(-y);
            if a.abs() > around / 2.0 {
                out.extend([0; 4]);
                continue;
            }
            let out_by = (x.hypot(y) - r) * -bend.signum();
            let (sx, sy) = (fw / 2.0 + a * r - 0.5, fh / 2.0 + out_by - 0.5);
            let (ix, iy, u, v) = (sx.floor() as i32, sy.floor() as i32, sx - sx.floor(), sy - sy.floor());
            let mut sum = [0f32; 4];
            for (dx, dy, k) in [(0, 0, (1.0 - u) * (1.0 - v)), (1, 0, u * (1.0 - v)), (0, 1, (1.0 - u) * v), (1, 1, u * v)] {
                let p = at(ix + dx, iy + dy);
                (0..4).for_each(|c| sum[c] += p[c] * k);
            }
            let alpha = sum[3];
            out.extend([0, 1, 2].map(|c| if alpha > 0.0 { (sum[c] / alpha).round() as u8 } else { 0 }));
            out.push(alpha.round() as u8);
        }
    }
    (ow, oh, out)
}

/// Blurs the ink: averaging three times over looks like a real glow.
fn softened(ink: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let r = (r / 1.5).round().max(1.0) as usize;
    let mut a = ink.to_vec();
    let mut line = vec![];
    for _ in 0..3 {
        for (count, len, step, next) in [(h, w, 1, w), (w, h, w, 1)] {
            for i in 0..count {
                line.clear();
                line.extend((0..len).map(|j| a[i * next + j * step]));
                let mut sum: f32 = line[..r.min(len)].iter().sum();
                for j in 0..len {
                    sum += line.get(j + r).unwrap_or(&0.0);
                    a[i * next + j * step] = sum / (2 * r + 1) as f32;
                    sum -= if j >= r { line[j - r] } else { 0.0 };
                }
            }
        }
    }
    a
}

/// Grows the ink outwards by `r` pixels.
fn spread(ink: &[f32], w: usize, h: usize, r: f32) -> Vec<f32> {
    let n = r.ceil() as i32 + 1;
    let mut brush = vec![];
    for dy in -n..=n {
        for dx in -n..=n {
            let c = (r + 0.5 - ((dx * dx + dy * dy) as f32).sqrt()).clamp(0.0, 1.0);
            if c > 0.0 {
                brush.push((dx, dy, c));
            }
        }
    }
    let mut out = vec![0f32; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let v = ink[y as usize * w + x as usize];
            if v == 0.0 {
                continue;
            }
            for &(dx, dy, c) in &brush {
                let (px, py) = (x + dx, y + dy);
                if px >= 0 && py >= 0 && px < w as i32 && py < h as i32 {
                    let o = &mut out[py as usize * w + px as usize];
                    *o = o.max(v * c);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_can_be_thick_and_bent_and_lit() {
        let mut fonts = Fonts::default();
        let plain = Text { content: "Hello there".into(), shadow: false, ..Default::default() };
        let mut draw = |t: &Text, lit| fonts.draw(t, 1.0, usize::MAX, lit).unwrap();
        let ink = |p: &(u32, u32, Vec<u8>)| p.2.as_chunks::<4>().0.iter().map(|c| c[3] as u64).sum::<u64>();
        let one = draw(&plain, (0, 0));
        assert!(ink(&draw(&Text { bold: true, ..plain.clone() }, (0, 0))) > ink(&one) * 11 / 10);
        // Leaning over does not make letters any bigger.
        let lean = ink(&draw(&Text { italic: true, ..plain.clone() }, (0, 0)));
        assert!(lean.abs_diff(ink(&one)) < ink(&one) / 50, "{lean} instead of {}", ink(&one));
        for bend in [0.5, -0.5] {
            let arch = draw(&Text { bend, ..plain.clone() }, (0, 0));
            assert!(arch.1 > one.1 * 3 / 2 && arch.0 < one.0, "{} x {}", arch.0, arch.1);
            assert!(ink(&arch).abs_diff(ink(&one)) < ink(&one) / 10, "nothing gets lost");
        }
        let lit = draw(&plain, (0, 5));
        let yellow = |p: &(u32, u32, Vec<u8>)| p.2.as_chunks::<4>().0.iter().filter(|c| c[3] > 200 && c[2] < 60).count();
        assert!(yellow(&one) == 0 && yellow(&lit) > 100);
        assert_eq!(crate::model::words("one  two\nthree"), [(0, 3), (5, 8), (9, 14)]);
    }
}
