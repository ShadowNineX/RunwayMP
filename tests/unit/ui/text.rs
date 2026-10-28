use super::*;

#[test]
fn banner_keeps_unicode_boundaries_and_repairs_invalid_utf8() {
    assert_eq!(banner_label("😀日abcdefgh", 5), "😀日...");
    assert_eq!(banner_label("Å日本😀", 4), "Å日本😀");
    assert_eq!(banner_label("\u{fffd}", 40), "�");
}

#[test]
fn banner_collapses_line_separators_and_honors_tiny_limits() {
    assert_eq!(
        banner_label(" one\r\n two\u{2028}three ", 40),
        "one two three"
    );
    assert_eq!(banner_label("abcd", 2), "..");
    assert_eq!(banner_label("abc", 0), "");
}

#[test]
fn code_is_bounded_identifier() {
    assert_eq!(room_or_party_code(" room/abc_DEF-123456 "), "roomabc_DEF-");
}
