//! Test-only Steam API shim, compiled as a temporary cdylib by steam_identity.rs.
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

#[repr(C)]
struct CallbackVtable {
    run: unsafe extern "system" fn(*mut Callback, *mut c_void),
    run2: unsafe extern "system" fn(*mut Callback, *mut c_void, bool, u64),
    size: unsafe extern "system" fn(*mut Callback) -> i32,
}
#[repr(C)]
struct Callback {
    vtable: *const CallbackVtable,
    _flags: u8,
    _padding: [u8; 3],
    _callback: i32,
}

static CALLBACK: Mutex<Option<usize>> = Mutex::new(None);
static NEXT_HANDLE: AtomicU32 = AtomicU32::new(100);
static CANCELLED: AtomicU32 = AtomicU32::new(0);
static REGISTERED: AtomicU32 = AtomicU32::new(0);
static UNREGISTERED: AtomicU32 = AtomicU32::new(0);
const STEAM_ID: u64 = 76_561_198_000_000_001;

#[unsafe(no_mangle)]
pub extern "system" fn SteamInternal_FindOrCreateUserInterface(
    user: i32,
    _: *const c_char,
) -> *mut c_void {
    if user == 7 {
        1usize as *mut c_void
    } else {
        std::ptr::null_mut()
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn SteamAPI_GetHSteamUser() -> i32 {
    7
}
#[unsafe(no_mangle)]
pub extern "system" fn SteamAPI_ISteamUser_BLoggedOn(user: *mut c_void) -> bool {
    user == 1usize as *mut c_void
}
#[unsafe(no_mangle)]
pub extern "system" fn SteamAPI_ISteamUser_GetSteamID(_: *mut c_void) -> u64 {
    STEAM_ID
}
#[unsafe(no_mangle)]
pub unsafe extern "system" fn SteamAPI_ISteamUser_GetAuthSessionTicket(
    _: *mut c_void,
    buffer: *mut c_void,
    size: i32,
    written: *mut u32,
) -> u32 {
    if buffer.is_null() || size < 4 || written.is_null() {
        return 0;
    }
    unsafe {
        std::ptr::copy_nonoverlapping([0xde, 0xad, 0xbe, 0xef].as_ptr(), buffer.cast::<u8>(), 4);
        *written = 4;
    }
    NEXT_HANDLE.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub extern "system" fn SteamAPI_ISteamUser_CancelAuthTicket(_: *mut c_void, handle: u32) {
    CANCELLED.store(handle, Ordering::SeqCst);
}
#[unsafe(no_mangle)]
pub extern "system" fn SteamAPI_RegisterCallback(callback: *mut c_void, _: i32) {
    *CALLBACK.lock().expect("callback mutex poisoned") = Some(callback as usize);
    REGISTERED.fetch_add(1, Ordering::SeqCst);
}
#[unsafe(no_mangle)]
pub extern "system" fn SteamAPI_UnregisterCallback(callback: *mut c_void) {
    let mut stored = CALLBACK.lock().expect("callback mutex poisoned");
    if *stored == Some(callback as usize) {
        *stored = None;
        UNREGISTERED.fetch_add(1, Ordering::SeqCst);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn FakeSteam_SetNextHandle(handle: u32) {
    NEXT_HANDLE.store(handle, Ordering::SeqCst);
}
#[unsafe(no_mangle)]
pub extern "system" fn FakeSteam_CancelledHandle() -> u32 {
    CANCELLED.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub extern "system" fn FakeSteam_RegisteredCount() -> u32 {
    REGISTERED.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub extern "system" fn FakeSteam_UnregisteredCount() -> u32 {
    UNREGISTERED.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub extern "system" fn FakeSteam_DispatchOnThread(handle: u32, result: u32) {
    std::thread::spawn(move || {
        let callback = *CALLBACK.lock().expect("callback mutex poisoned");
        if let Some(callback) = callback {
            let callback = callback as *mut Callback;
            let mut response = [handle, result];
            unsafe {
                ((*(*callback).vtable).run)(callback, response.as_mut_ptr().cast());
            }
        }
    })
    .join()
    .expect("fake callback worker panicked");
}
