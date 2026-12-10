//! Turns a text clip into a picture.
use crate::model::Text;
use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use std::collections::HashMap;
use std::path::PathBuf;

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
    fn get(&mut self, file: &str) -> Option<FontArc> {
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

    /// Straight-alpha RGBA. `px` is how many pixels one canvas pixel becomes.
    pub fn draw(&mut self, t: &Text, px: f32) -> Option<(u32, u32, Vec<u8>)> {
        let font = self.get(&t.font)?;
        let font = font.as_scaled(PxScale::from((t.size * px).clamp(4.0, 800.0)));
        let outline = t.outline * px;
        let drop = if t.shadow { (t.size * px * 0.05).max(1.0) } else { 0.0 };
        let pad = outline.ceil() + drop.ceil() + 2.0;
        let advance = |line: &str| {
            let mut w = 0.0;
            let mut prev = None;
            for ch in line.chars() {
                let id = font.glyph_id(ch);
                w += prev.map_or(0.0, |p| font.kern(p, id)) + font.h_advance(id);
                prev = Some(id);
            }
            w
        };
        let lines: Vec<&str> = t.content.lines().collect();
        let widths: Vec<f32> = lines.iter().map(|l| advance(l)).collect();
        let widest = widths.iter().copied().fold(1.0, f32::max);
        let step = font.height() + font.line_gap();
        let w = (widest + pad * 2.0).ceil().min(8192.0) as usize;
        let h = (step * lines.len().max(1) as f32 + pad * 2.0).ceil().min(8192.0) as usize;
        let mut ink = vec![0f32; w * h];
        for (i, line) in lines.iter().enumerate() {
            let mut x = pad + (widest - widths[i]) / 2.0;
            let y = pad + step * i as f32 + font.ascent();
            let mut prev = None;
            for ch in line.chars() {
                let id = font.glyph_id(ch);
                x += prev.map_or(0.0, |p| font.kern(p, id));
                if let Some(o) = font.outline_glyph(id.with_scale_and_position(font.scale(), point(x, y))) {
                    let b = o.px_bounds();
                    o.draw(|gx, gy, c| {
                        let (px, py) = (gx as i32 + b.min.x as i32, gy as i32 + b.min.y as i32);
                        if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                            let i = py as usize * w + px as usize;
                            ink[i] = ink[i].max(c);
                        }
                    });
                }
                x += font.h_advance(id);
                prev = Some(id);
            }
        }
        let fat = if outline >= 0.5 { spread(&ink, w, h, outline) } else { vec![] };
        let d = drop as usize;
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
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
                if d > 0 && x >= d && y >= d {
                    let j = i - d * w - d;
                    over([0, 0, 0, 150], if fat.is_empty() { ink[j] } else { fat[j] });
                }
                if !fat.is_empty() {
                    over(t.outline_color, fat[i]);
                }
                over(t.color, ink[i]);
                let a = px[3];
                out.extend([0, 1, 2].map(|k| if a > 0.0 { (px[k] / a * 255.0).round() as u8 } else { 0 }));
                out.push((a * 255.0).round() as u8);
            }
        }
        Some((w as u32, h as u32, out))
    }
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
