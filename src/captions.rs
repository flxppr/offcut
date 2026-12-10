//! Caption files.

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

    #[test]
    fn reads_captions() {
        let srt = "\u{feff}1\r\n00:00:01,500 --> 00:00:03,000 X1:40\r\n<i>Hello</i>\r\nthere\r\n\r\n2\r\nbroken\r\n\r\n3\r\n01:00:00.000 --> 01:00:01.250\r\nBye\r\n\r\n4\r\n00:00:00,100 --> 00:00:00,900\r\nLate\r\n";
        assert_eq!(parse(srt), [(0.1, 0.9, "Late".into()), (1.5, 3.0, "Hello\nthere".into()), (3600.0, 3601.25, "Bye".into())]);
    }
}
