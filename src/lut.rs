//! Colour tables (.cube files), which turn every colour into another.
use std::path::Path;

/// How many steps a table has for each of red, green and blue, and its colours: red changes fastest, blue slowest.
pub fn load(path: &Path) -> Result<(usize, Vec<[f32; 3]>), String> {
    let text = std::fs::read(path).map_err(|e| e.to_string())?;
    parse(&String::from_utf8_lossy(&text))
}

fn parse(text: &str) -> Result<(usize, Vec<[f32; 3]>), String> {
    let three = |s: &str| {
        let v: Vec<f32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        <[f32; 3]>::try_from(v).ok().filter(|v| v.iter().all(|x| x.is_finite()))
    };
    let mut n = 0;
    let mut out = vec![];
    for line in text.lines().map(str::trim) {
        if let Some(size) = line.strip_prefix("LUT_3D_SIZE") {
            n = size.trim().parse().unwrap_or(0);
        } else if line.starts_with("LUT_1D_SIZE") {
            return Err("Only 3D color tables work.".into());
        } else if line.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') {
            out.push(three(line).ok_or("There is a broken line in that file.")?);
        }
    }
    if !(2..=90).contains(&n) || out.len() != n * n * n {
        return Err("That is not a color table.".into());
    }
    Ok((n, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tables_and_refuses_others() {
        let good = "TITLE \"x\"\n# note\nLUT_3D_SIZE 2\nDOMAIN_MIN 0 0 0\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1e0\n";
        let (n, all) = parse(good).unwrap();
        assert_eq!((n, all[1], all[4]), (2, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]));
        assert!(parse("LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(parse("LUT_3D_SIZE 99999999\n").is_err());
        assert!(parse(&good.replace("1 0 1", "1 nan 1")).is_err());
        assert!(parse("hello").is_err());
    }
}
