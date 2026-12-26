//! Titles from file names, for files whose tags say nothing useful.

use std::sync::LazyLock;

use regex::Regex;

static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s.(\[_-]((?:19|20)\d\d)(?:[\s.)\]_-]|$)").unwrap());
static EPISODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bs(\d{1,2})[\s._-]?e(\d{1,3})\b|\b(\d{1,2})x(\d{2,3})\b").unwrap());

/// "The.Matrix.1999.1080p.BluRay" -> ("The Matrix", Some(1999)).
pub fn movie(stem: &str) -> (String, Option<i64>) {
    match YEAR.captures_iter(stem).last() {
        Some(c) => {
            let start = c.get(0).unwrap().start();
            let title = tidy(&stem[..start]);
            let year = c[1].parse().ok();
            if title.is_empty() { (tidy(stem), None) } else { (title, year) }
        }
        None => (tidy(stem), None),
    }
}

/// "Show.Name.S01E02.Pilot" -> (1, 2, "Pilot").
pub fn episode(stem: &str) -> Option<(i64, i64, String)> {
    let c = EPISODE.captures(stem)?;
    let (s, e) = match (c.get(1), c.get(2)) {
        (Some(s), Some(e)) => (s, e),
        _ => (c.get(3)?, c.get(4)?),
    };
    let rest = tidy(&stem[c.get(0)?.end()..]);
    Some((s.as_str().parse().ok()?, e.as_str().parse().ok()?, strip_release_junk(&rest)))
}

fn strip_release_junk(s: &str) -> String {
    const JUNK: &[&str] = &["2160p", "1080p", "720p", "480p", "web-dl", "webrip", "bluray", "hdtv", "x264", "x265", "hevc", "h264", "h265"];
    let words: Vec<&str> = s.split(' ').collect();
    let end = words.iter().position(|w| JUNK.contains(&w.to_lowercase().as_str())).unwrap_or(words.len());
    words[..end].join(" ").trim().to_string()
}

fn tidy(s: &str) -> String {
    let s: String = s.chars().map(|c| if c == '.' || c == '_' { ' ' } else { c }).collect();
    s.trim_matches(|c: char| c.is_whitespace() || "-([".contains(c))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movies() {
        assert_eq!(movie("The.Matrix.1999.1080p.BluRay.x264"), ("The Matrix".into(), Some(1999)));
        assert_eq!(movie("Blade Runner 2049 (2017)"), ("Blade Runner 2049".into(), Some(2017)));
        assert_eq!(movie("2001 A Space Odyssey (1968)"), ("2001 A Space Odyssey".into(), Some(1968)));
        assert_eq!(movie("Home Movie"), ("Home Movie".into(), None));
        assert_eq!(movie("1917"), ("1917".into(), None));
    }

    #[test]
    fn episodes() {
        assert_eq!(episode("Show.Name.S01E02.Pilot.1080p.WEB-DL"), Some((1, 2, "Pilot".into())));
        assert_eq!(episode("Show - s3e10"), Some((3, 10, "".into())));
        assert_eq!(episode("Show 2x05 The Return"), Some((2, 5, "The Return".into())));
        assert_eq!(episode("Not an episode"), None);
    }
}
