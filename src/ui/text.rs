//! Text normalization shared by the UMG renderer and tests.

/// Returns a one-line, character-bounded UMG banner label.
///
/// `chars()` intentionally replaces malformed UTF-8 with U+FFFD.  That keeps
/// labels valid for `FText` instead of silently sending an invalid byte string
/// across the bridge.
pub fn banner_label(value: &str, maximum: usize) -> String {
    if maximum == 0 || value.is_empty() {
        return String::new();
    }

    let mut line = String::with_capacity(value.len());
    let mut pending_space = false;
    for character in value.chars() {
        let space = character.is_whitespace()
            || matches!(character, '\u{7f}' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if space {
            pending_space = !line.is_empty();
        } else {
            if pending_space {
                line.push(' ');
                pending_space = false;
            }
            line.push(character);
        }
    }

    let count = line.chars().count();
    if count <= maximum {
        return line;
    }
    let prefix = maximum.saturating_sub(3);
    let mut result: String = line.chars().take(prefix).collect();
    result.push_str(&"..."[..maximum.min(3)]);
    result
}

/// Codes are intentionally small and boring: they are identifiers, never free
/// form paths or URLs.  Preserve the prior 12-character limit so a pasted code
/// cannot reflow the UMG field.
pub fn room_or_party_code(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
        .take(12)
        .collect()
}

#[cfg(test)]
#[path = "../../tests/unit/ui/text.rs"]
mod tests;
