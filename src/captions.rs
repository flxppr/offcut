//! Caption files.
use crate::model::{Project, Source};

/// The lines of an SRT file as (start, end, text).
pub fn parse(srt: &str) -> Vec<(f64, f64, String)> {
    let time = |s: &str| {
        let mut n = s.trim().split([':', ',', '.']).map(|p| p.trim().parse::<f64>().ok());
        Some(n.next()?? * 3600.0 + n.next()?? * 60.0 + n.next()?? + n.next()?? / 1000.0)
    };
    let plain = srt.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let block = |b: &str| {
        let mut lines = b.lines().skip_while(|l| !l.contains("-->"));
        let (a, z) = lines.next()?.split_once("-->")?;
        // Anything after the time is where to put it, which is up to the user here.
        let (a, z) = (time(a)?, time(z.split_whitespace().next()?)?);
        let text = lines.map(without_tags).collect::<Vec<_>>().join("\n");
        (z > a && !text.trim().is_empty()).then(|| (a, z, text.trim().to_string()))
    };
    let mut lines: Vec<_> = plain.split("\n\n").filter_map(block).collect();
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines
}

/// The texts of a project as an SRT file.
pub fn write(p: &Project) -> String {
    let texts = p.tracks.iter().filter(|t| !t.hidden).flat_map(|t| &t.clips);
    let mut lines: Vec<(f64, f64, &str)> = texts.filter_map(|c| if let Source::Text(t) = &c.source { Some((c.start, c.end(), t.content.trim())) } else { None }).collect();
    lines.retain(|l| !l.2.is_empty());
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    let time = |t: f64| {
        let ms = (t * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    // An empty line would end the caption early.
    let text = |s: &str| s.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\r\n");
    lines.iter().enumerate().map(|(i, (a, z, s))| format!("{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, time(*a), time(*z), text(s))).collect()
}

fn without_tags(line: &str) -> String {
    let mut inside = false;
    line.chars()
        .filter(|c| {
            let keep = !inside && *c != '<';
            inside = if inside { *c != '>' } else { *c == '<' };
            keep
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Clip, Text};

    #[test]
    fn writes_captions() {
        let mut p = Project::default();
        let text = |s: &str| Source::Text(Text { content: s.into(), ..Default::default() });
        p.tracks[1].insert(Clip::new(1, text("Later"), 3700.5, 1.0));
        p.tracks[1].insert(Clip::new(2, text("Hello\n\nthere"), 1.25, 2.0));
        p.tracks[1].insert(Clip::new(3, Source::Adjust, 5.0, 2.0));
        assert_eq!(parse(&write(&p)), [(1.25, 3.25, "Hello\nthere".into()), (3700.5, 3701.5, "Later".into())]);
    }

    #[test]
    fn reads_captions() {
        let srt = "\u{feff}1\r\n00:00:01,500 --> 00:00:03,000 X1:40\r\n<i>Hello</i>\r\nthere\r\n\r\n2\r\nbroken\r\n\r\n3\r\n01:00:00.000 --> 01:00:01.250\r\nBye\r\n\r\n4\r\n00:00:00,100 --> 00:00:00,900\r\nLate\r\n";
        assert_eq!(parse(srt), [(0.1, 0.9, "Late".into()), (1.5, 3.0, "Hello\nthere".into()), (3600.0, 3601.25, "Bye".into())]);
    }
}
