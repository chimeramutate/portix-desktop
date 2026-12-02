//! A terminal theme an extension adds: a JSON file with a name, foreground,
//! background and the 16 ANSI colors, each `#rrggbb`.
//!
//! ```json
//! { "name": "Osaka", "foreground": "#c0caf5", "background": "#1a1b26",
//!   "ansi": ["#15161e", "#f7768e", "...16 in all"] }
//! ```

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq)]
pub struct ThemeFile {
    pub name: String,
    pub foreground: u32,
    pub background: u32,
    pub ansi: [u32; 16],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    name: String,
    foreground: String,
    background: String,
    ansi: Vec<String>,
}

fn color(s: &str) -> Result<u32, String> {
    let hex = s.strip_prefix('#').filter(|h| h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()));
    hex.and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| format!("\"{s}\" is not a color like #1a1b26."))
}

impl ThemeFile {
    pub fn parse(json: &[u8]) -> Result<ThemeFile, String> {
        let raw: Raw = serde_json::from_slice(json).map_err(|e| format!("The theme is not valid: {e}"))?;
        let name: String = raw.name.chars().filter(|c| !c.is_control()).take(40).collect::<String>().trim().to_owned();
        if name.is_empty() {
            return Err("The theme has no name.".into());
        }
        if raw.ansi.len() != 16 {
            return Err(format!("A theme has 16 ANSI colors; this one has {}.", raw.ansi.len()));
        }
        let mut ansi = [0; 16];
        for (slot, c) in ansi.iter_mut().zip(&raw.ansi) {
            *slot = color(c)?;
        }
        Ok(ThemeFile { name, foreground: color(&raw.foreground)?, background: color(&raw.background)?, ansi })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn json(name: &str) -> String {
        let ansi: Vec<String> = (0..16).map(|i| format!("\"#{:06x}\"", i * 0x111111 % 0xffffff)).collect();
        format!(r##"{{"name":"{name}","foreground":"#c0caf5","background":"#1a1b26","ansi":[{}]}}"##, ansi.join(","))
    }

    #[test]
    fn reads_a_theme() {
        let t = ThemeFile::parse(json("Osaka").as_bytes()).unwrap();
        assert_eq!((t.name.as_str(), t.background), ("Osaka", 0x1a1b26));
    }

    #[test]
    fn refuses_bad_colors_and_counts() {
        assert!(ThemeFile::parse(json("Osaka").replace("#c0caf5", "red").as_bytes()).is_err());
        assert!(ThemeFile::parse(json("Osaka").replace("#c0caf5", "#c0caf").as_bytes()).is_err());
        assert!(ThemeFile::parse(br##"{"name":"x","foreground":"#000000","background":"#000000","ansi":["#000000"]}"##).is_err());
        assert!(ThemeFile::parse(json("  ").as_bytes()).is_err());
    }
}
