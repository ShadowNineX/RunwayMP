use std::time::{Duration, UNIX_EPOCH};

use runwaymp_server::admission::{AdmissionClaims, AdmissionIssuer};

#[test]
fn worker_ticket_is_bound_to_its_room_and_worker_and_rejects_tampering() {
    let issuer = AdmissionIssuer::new(&[7; 32]).unwrap();
    let claims = AdmissionClaims {
        player_id: "local-1".into(),
        room_id: "room-1".into(),
        worker_id: "worker-1".into(),
        nonce: "nonce-1".into(),
        expires_unix: 60,
    };
    let token = issuer.issue(&claims).unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(59);
    assert_eq!(
        issuer
            .verify_worker(&token, "room-1", "worker-1", now)
            .unwrap(),
        claims
    );
    assert!(
        issuer
            .verify_worker(&token, "room-2", "worker-1", now)
            .is_err()
    );
    assert!(
        issuer
            .verify_worker(&token, "room-1", "worker-2", now)
            .is_err()
    );
    assert!(
        issuer
            .verify_worker(&token, "room-1", "worker-1", now + Duration::from_secs(1))
            .is_err()
    );
    let mut tampered = token.into_bytes();
    tampered[0] = if tampered[0] == b'A' { b'B' } else { b'A' };
    assert!(
        issuer
            .verify_worker(
                std::str::from_utf8(&tampered).unwrap(),
                "room-1",
                "worker-1",
                now
            )
            .is_err()
    );
    assert!(AdmissionIssuer::new(&[7; 31]).is_err());
}
