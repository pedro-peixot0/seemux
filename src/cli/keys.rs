//! Key-name parser for `seemux send-key` and the `send-key` JSON-RPC command.
//!
//! Translates human-friendly key names (e.g. `enter`, `ctrl+c`, `shift+tab`,
//! `escape`, `up`, `alt+x`) into raw terminal escape/control byte sequences.

/// Parse a single key token into raw terminal bytes.
pub fn parse_key(raw: &str) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty key name".to_string());
    }

    let lower = trimmed.to_ascii_lowercase();

    // Named keys (case-insensitive)
    if let Some(bytes) = parse_named_key(&lower) {
        return Ok(bytes);
    }

    // Modifier prefixes: ctrl+<key> / c-<key>, alt+<key> / m-<key>
    if let Some(rest) = lower.strip_prefix("ctrl+").or_else(|| lower.strip_prefix("c-")) {
        return parse_ctrl_key(rest, raw);
    }

    if let Some(rest) = lower.strip_prefix("alt+").or_else(|| lower.strip_prefix("m-")) {
        return parse_alt_key(rest, raw);
    }

    // Single printable ASCII character passed verbatim (preserving original case)
    if trimmed.len() == 1 {
        let b = trimmed.as_bytes()[0];
        if (0x20..=0x7e).contains(&b) {
            return Ok(vec![b]);
        }
    }

    Err(format!("unknown key: {raw}"))
}

/// Parse a slice of key tokens into a single concatenated byte vector.
/// Fails atomically on the first invalid key (never returns partial bytes).
pub fn parse_keys(keys: &[String]) -> Result<Vec<u8>, String> {
    if keys.is_empty() {
        return Err("at least one key is required".to_string());
    }

    let mut out = Vec::new();
    for key in keys {
        out.extend_from_slice(&parse_key(key)?);
    }
    Ok(out)
}

fn parse_named_key(lower: &str) -> Option<Vec<u8>> {
    let bytes: &[u8] = match lower {
        "enter" | "return" | "cr" => b"\r",
        "lf" | "newline" => b"\n",
        "tab" => b"\t",
        "shift+tab" | "s-tab" | "btab" | "backtab" => b"\x1b[Z",
        "escape" | "esc" => b"\x1b",
        "backspace" | "bs" | "bspace" => b"\x7f",
        "space" => b" ",
        "delete" | "del" | "dc" => b"\x1b[3~",
        "insert" | "ins" | "ic" => b"\x1b[2~",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "right" => b"\x1b[C",
        "left" => b"\x1b[D",
        "home" => b"\x1b[H",
        "end" => b"\x1b[F",
        "pageup" | "pgup" | "ppage" => b"\x1b[5~",
        "pagedown" | "pgdn" | "npage" => b"\x1b[6~",
        "f1" => b"\x1bOP",
        "f2" => b"\x1bOQ",
        "f3" => b"\x1bOR",
        "f4" => b"\x1bOS",
        "f5" => b"\x1b[15~",
        "f6" => b"\x1b[17~",
        "f7" => b"\x1b[18~",
        "f8" => b"\x1b[19~",
        "f9" => b"\x1b[20~",
        "f10" => b"\x1b[21~",
        "f11" => b"\x1b[23~",
        "f12" => b"\x1b[24~",
        "shift+enter" | "s-enter" => b"\x1b[13;2u",
        _ => return None,
    };

    Some(bytes.to_vec())
}

fn parse_ctrl_key(rest: &str, raw: &str) -> Result<Vec<u8>, String> {
    if rest.len() == 1 {
        let b = rest.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Ok(vec![b - b'a' + 1]);
        }
        let special = match b {
            b'@' | b' ' | b'2' => Some(0x00),
            b'[' | b'3' => Some(0x1b),
            b'\\' | b'4' => Some(0x1c),
            b']' | b'5' => Some(0x1d),
            b'^' | b'6' => Some(0x1e),
            b'_' | b'7' => Some(0x1f),
            b'?' | b'8' => Some(0x7f),
            _ => None,
        };
        if let Some(code) = special {
            return Ok(vec![code]);
        }
    }

    match rest {
        "space" => Ok(vec![0x00]),
        "enter" | "return" => Ok(vec![b'\n']),
        "up" => Ok(b"\x1b[1;5A".to_vec()),
        "down" => Ok(b"\x1b[1;5B".to_vec()),
        "right" => Ok(b"\x1b[1;5C".to_vec()),
        "left" => Ok(b"\x1b[1;5D".to_vec()),
        _ => Err(format!("unknown key: {raw}")),
    }
}

fn parse_alt_key(rest: &str, raw: &str) -> Result<Vec<u8>, String> {
    if rest.len() == 1 {
        let b = rest.as_bytes()[0];
        if (0x20..=0x7e).contains(&b) {
            return Ok(vec![0x1b, b]);
        }
    }

    match rest {
        "enter" | "return" => Ok(b"\x1b\r".to_vec()),
        "backspace" | "bs" => Ok(b"\x1b\x7f".to_vec()),
        "up" => Ok(b"\x1b[1;3A".to_vec()),
        "down" => Ok(b"\x1b[1;3B".to_vec()),
        "right" => Ok(b"\x1b[1;3C".to_vec()),
        "left" => Ok(b"\x1b[1;3D".to_vec()),
        _ => Err(format!("unknown key: {raw}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_keys() {
        assert_eq!(parse_key("enter").unwrap(), b"\r");
        assert_eq!(parse_key("RETURN").unwrap(), b"\r");
        assert_eq!(parse_key("tab").unwrap(), b"\t");
        assert_eq!(parse_key("shift+tab").unwrap(), b"\x1b[Z");
        assert_eq!(parse_key("btab").unwrap(), b"\x1b[Z");
        assert_eq!(parse_key("escape").unwrap(), b"\x1b");
        assert_eq!(parse_key("esc").unwrap(), b"\x1b");
        assert_eq!(parse_key("backspace").unwrap(), b"\x7f");
        assert_eq!(parse_key("space").unwrap(), b" ");
        assert_eq!(parse_key("up").unwrap(), b"\x1b[A");
        assert_eq!(parse_key("down").unwrap(), b"\x1b[B");
        assert_eq!(parse_key("right").unwrap(), b"\x1b[C");
        assert_eq!(parse_key("left").unwrap(), b"\x1b[D");
        assert_eq!(parse_key("shift+enter").unwrap(), b"\x1b[13;2u");
    }

    #[test]
    fn parses_ctrl_and_alt_modifiers() {
        assert_eq!(parse_key("ctrl+a").unwrap(), vec![0x01]);
        assert_eq!(parse_key("ctrl+c").unwrap(), vec![0x03]);
        assert_eq!(parse_key("C-d").unwrap(), vec![0x04]);
        assert_eq!(parse_key("Ctrl+L").unwrap(), vec![0x0c]);
        assert_eq!(parse_key("ctrl+z").unwrap(), vec![0x1a]);
        assert_eq!(parse_key("ctrl+space").unwrap(), vec![0x00]);
        assert_eq!(parse_key("alt+x").unwrap(), vec![0x1b, b'x']);
        assert_eq!(parse_key("M-f").unwrap(), vec![0x1b, b'f']);
        assert_eq!(parse_key("alt+enter").unwrap(), b"\x1b\r");
    }

    #[test]
    fn parses_single_printable_chars_preserving_case() {
        assert_eq!(parse_key("y").unwrap(), b"y");
        assert_eq!(parse_key("Y").unwrap(), b"Y");
        assert_eq!(parse_key("1").unwrap(), b"1");
    }

    #[test]
    fn rejects_unknown_or_empty_keys_atomically() {
        assert!(parse_key("").is_err());
        assert!(parse_key("bogus-key").is_err());
        assert!(parse_key("ctrl+bogus").is_err());
        assert!(parse_keys(&[]).is_err());
        assert!(parse_keys(&["enter".to_string(), "nope".to_string()]).is_err());
    }

    #[test]
    fn concatenates_multiple_keys() {
        let keys = vec!["y".to_string(), "enter".to_string()];
        assert_eq!(parse_keys(&keys).unwrap(), b"y\r");
    }
}
