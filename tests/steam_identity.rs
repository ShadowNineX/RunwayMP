#![cfg(windows)]

use runwaymp::services::steam::{State, SteamIdentity};
use std::{
    env,
    ffi::{OsStr, c_void},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type SetNextHandle = unsafe extern "system" fn(u32);
type DispatchOnThread = unsafe extern "system" fn(u32, u32);
type CancelledHandle = unsafe extern "system" fn() -> u32;
type RegisteredCount = unsafe extern "system" fn() -> u32;
type UnregisteredCount = unsafe extern "system" fn() -> u32;

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn wide_null(text: &OsStr) -> Vec<u16> {
    text.to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect()
}
fn temporary_dll() -> PathBuf {
    let nonce = UNIQUE.fetch_add(1, Ordering::Relaxed);
    let directory = env::temp_dir().join(format!(
        "runwaymp-steam-identity-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&directory).expect("create isolated fake Steam directory");
    let dll = directory.join("steam_api64.dll");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/steam_api_fake.rs");
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let status = Command::new(rustc)
        .args(["--edition=2024", "--crate-type=cdylib"])
        .arg(source)
        .arg("-o")
        .arg(&dll)
        .status()
        .expect("run rustc for fake Steam API");
    assert!(status.success(), "fake Steam API compilation failed");
    dll
}
unsafe fn fake_symbol<T: Copy>(module: *mut c_void, name: &[u8]) -> T {
    let address = unsafe { GetProcAddress(module, name.as_ptr()) }.expect("fake Steam export");
    unsafe { std::mem::transmute_copy(&address) }
}

#[test]
fn steam_identity_preserves_legacy_callback_and_cleanup_behavior() {
    let dll = temporary_dll();
    // The production client only borrows an existing steam_api64.dll via GetModuleHandleW.
    let loaded = unsafe { LoadLibraryW(wide_null(dll.as_os_str()).as_ptr()) };
    assert!(
        !loaded.is_null(),
        "load isolated fake Steam API into this process"
    );
    let set_next_handle: SetNextHandle =
        unsafe { fake_symbol(loaded, b"FakeSteam_SetNextHandle\0") };
    let dispatch: DispatchOnThread =
        unsafe { fake_symbol(loaded, b"FakeSteam_DispatchOnThread\0") };
    let cancelled: CancelledHandle = unsafe { fake_symbol(loaded, b"FakeSteam_CancelledHandle\0") };
    let registered: RegisteredCount =
        unsafe { fake_symbol(loaded, b"FakeSteam_RegisteredCount\0") };
    let unregistered: UnregisteredCount =
        unsafe { fake_symbol(loaded, b"FakeSteam_UnregisteredCount\0") };

    let mut identity = SteamIdentity::new();
    unsafe { set_next_handle(100) };
    assert!(identity.begin());
    assert_eq!(identity.poll(), State::Pending);
    assert_eq!(identity.steam_id(), "76561198000000001");
    assert_eq!(unsafe { registered() }, 1);

    unsafe { dispatch(999, 1) };
    assert_eq!(
        identity.poll(),
        State::Pending,
        "unrelated callback must not complete the request"
    );
    unsafe { dispatch(100, 2) };
    assert_eq!(identity.poll(), State::Failed);
    assert!(identity.ticket_hex().is_empty());
    assert!(!identity.error().is_empty());

    unsafe { set_next_handle(200) };
    assert!(identity.begin(), "failed requests can retry");
    unsafe { dispatch(100, 1) };
    assert_eq!(
        identity.poll(),
        State::Pending,
        "stale callback must not complete retry"
    );
    unsafe { dispatch(200, 1) };
    assert_eq!(
        identity.poll(),
        State::Ready,
        "worker callback reaches the owner poll"
    );
    assert_eq!(identity.ticket_hex(), "deadbeef");

    identity.cancel();
    assert_eq!(identity.poll(), State::Cancelled);
    assert_eq!(unsafe { cancelled() }, 200);
    assert_eq!(
        unsafe { unregistered() },
        2,
        "failed and cancelled requests unregister callbacks"
    );
    unsafe { dispatch(200, 1) };
    assert_eq!(
        identity.poll(),
        State::Cancelled,
        "post-cancel callback cannot revive request"
    );

    unsafe { set_next_handle(300) };
    assert!(identity.begin(), "cancelled request can restart");
    unsafe { dispatch(300, 1) };
    assert_eq!(identity.poll(), State::Ready);
    assert!(identity.begin_local_dev("local-test".into()));
    assert_eq!(identity.steam_id(), "local-test");
    assert!(identity.ticket_hex().len() > "runwaymp-local:local-test:".len() * 2);
    identity.cancel();
}
