use super::*;
#[test]
fn local_dev_proof_is_ready_and_unpredictably_sequenced() {
    let mut identity = SteamIdentity::new();
    assert!(identity.begin_local_dev("local-1234".into()));
    assert_eq!(identity.poll(), State::Ready);
    assert_eq!(identity.steam_id(), "local-1234");
    assert!(
        String::from_utf8(identity.proof())
            .unwrap()
            .starts_with("runwaymp-local:local-1234:")
    );
    identity.cancel();
    assert_eq!(identity.poll(), State::Cancelled);
}
#[test]
fn callback_mailbox_filters_stale_handles_and_cancellation() {
    let mut identity = SteamIdentity::new();
    identity.owner = Some(thread::current().id());
    identity.state = State::Pending;
    identity.ticket_handle = 100;
    let wrong = [999u32, ERESULT_OK as u32];
    unsafe {
        callback_run(&mut *identity.callback, wrong.as_ptr().cast_mut().cast());
    }
    assert_eq!(identity.poll(), State::Pending);
    let rejected = [100u32, 2u32];
    unsafe {
        callback_run(&mut *identity.callback, rejected.as_ptr().cast_mut().cast());
    }
    assert_eq!(identity.poll(), State::Failed);
    assert!(identity.ticket_hex().is_empty());
    assert!(!identity.error().is_empty());
    identity.error.clear();
    identity.state = State::Pending;
    identity.ticket_handle = 200;
    let stale = [100u32, ERESULT_OK as u32];
    unsafe {
        callback_run(&mut *identity.callback, stale.as_ptr().cast_mut().cast());
    }
    assert_eq!(identity.poll(), State::Pending);
    let ready = [200u32, ERESULT_OK as u32];
    unsafe {
        callback_run(&mut *identity.callback, ready.as_ptr().cast_mut().cast());
    }
    assert_eq!(identity.poll(), State::Ready);
    identity.cancel();
    assert_eq!(identity.poll(), State::Cancelled);
}
