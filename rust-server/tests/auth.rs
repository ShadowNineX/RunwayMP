use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use runwaymp_server::auth::{Auth, AuthError, Proof, Verifier};

fn proof(nonce: u32) -> Proof {
    Proof {
        steam_id: "local-test".into(),
        ticket: format!("runwaymp-local:local-test:{nonce}")
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect(),
    }
}

#[test]
fn local_proof_is_loopback_only_single_use_and_supersedes_an_old_session() {
    let auth = Auth::new(Verifier::Loopback);
    assert_eq!(
        auth.authenticate(Ipv4Addr::new(192, 0, 2, 1).into(), proof(1))
            .err(),
        Some(AuthError::Rejected)
    );
    let localhost = Ipv4Addr::LOCALHOST.into();
    let old = auth.authenticate(localhost, proof(2)).unwrap();
    assert_eq!(
        auth.authenticate(localhost, proof(2)).err(),
        Some(AuthError::Busy)
    );
    let new = auth.authenticate(localhost, proof(3)).unwrap();
    assert!(auth.authorize(&old.access_token).is_none());
    assert_eq!(
        auth.authorize(&new.access_token).as_deref(),
        Some("local-test")
    );
    assert_eq!(
        auth.revoke(&new.access_token).as_deref(),
        Some("local-test")
    );
    assert!(auth.authorize(&new.access_token).is_none());
}

#[test]
fn expired_session_is_returned_once_for_lobby_cleanup() {
    let auth = Auth::new(Verifier::Loopback);
    let session = auth
        .authenticate(Ipv4Addr::LOCALHOST.into(), proof(1))
        .unwrap();
    let future = Instant::now() + Duration::from_secs(901);
    auth.expire_sessions(future, |players| assert_eq!(players, ["local-test"]));
    assert!(auth.authorize(&session.access_token).is_none());
    auth.expire_sessions(future, |_| panic!("expired session cleaned twice"));
}
