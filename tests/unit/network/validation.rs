use super::*;
#[test]
fn endpoint_and_utf8() {
    assert!(validate_endpoint("127.0.0.1", 7777).is_ok());
    assert!(validate_endpoint("bad address", 7777).is_err());
    assert!(valid_player_name("Tails"));
    assert!(!valid_player_name("\n"));
}
