use std::collections::VecDeque;
use std::ffi::{CString, c_char, c_void};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::{SystemTime, UNIX_EPOCH};

const CALLBACK_GET_AUTH_SESSION_TICKET_RESPONSE: i32 = 163;
const ERESULT_OK: i32 = 1;
const MAX_TICKET_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Pending,
    Ready,
    Failed,
    Cancelled,
}

type FindUserInterface = unsafe extern "system" fn(i32, *const c_char) -> *mut c_void;
type GetHSteamUser = unsafe extern "system" fn() -> i32;
type IsLoggedOn = unsafe extern "system" fn(*mut c_void) -> bool;
type GetSteamId = unsafe extern "system" fn(*mut c_void) -> u64;
type GetAuthSessionTicket =
    unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut u32) -> u32;
type CancelAuthTicket = unsafe extern "system" fn(*mut c_void, u32);
type RegisterCallback = unsafe extern "system" fn(*mut c_void, i32);
type UnregisterCallback = unsafe extern "system" fn(*mut c_void);

#[derive(Clone, Copy)]
struct SteamApi {
    find_user_interface: FindUserInterface,
    get_hsteam_user: GetHSteamUser,
    is_logged_on: IsLoggedOn,
    get_steam_id: GetSteamId,
    get_auth_session_ticket: GetAuthSessionTicket,
    cancel_auth_ticket: CancelAuthTicket,
    register_callback: RegisterCallback,
    unregister_callback: UnregisterCallback,
}
static API: OnceLock<SteamApi> = OnceLock::new();

#[repr(C)]
struct CallbackVtable {
    run: unsafe extern "system" fn(*mut Callback, *mut c_void),
    run2: unsafe extern "system" fn(*mut Callback, *mut c_void, bool, u64),
    size: unsafe extern "system" fn(*mut Callback) -> i32,
}
struct CallbackMailbox {
    responses: Mutex<VecDeque<(u32, i32)>>,
}
#[repr(C)]
struct Callback {
    vtable: *const CallbackVtable,
    flags: u8,
    _padding: [u8; 3],
    callback: i32,
    mailbox: *const CallbackMailbox,
}
unsafe extern "system" fn callback_run(this: *mut Callback, data: *mut c_void) {
    if this.is_null() || data.is_null() {
        return;
    }
    let words = data.cast::<u32>(); /* Steam's response is { HAuthTicket, EResult }. */
    let response = unsafe { (*words, *words.add(1) as i32) };
    let mailbox = unsafe { (*this).mailbox.as_ref() };
    if let Some(mailbox) = mailbox {
        let Ok(mut responses) = mailbox.responses.lock() else {
            return;
        };
        if responses.len() == 32 {
            responses.pop_front();
        }
        responses.push_back(response);
    }
}
unsafe extern "system" fn callback_run2(this: *mut Callback, data: *mut c_void, _: bool, _: u64) {
    unsafe {
        callback_run(this, data);
    }
}
unsafe extern "system" fn callback_size(_: *mut Callback) -> i32 {
    8
}
static CALLBACK_VTABLE: CallbackVtable = CallbackVtable {
    run: callback_run,
    run2: callback_run2,
    size: callback_size,
};

/// Borrows the already-loaded Neodash Steam API. It deliberately never loads,
/// initializes, shuts down, or pumps Steam: the game owns those operations.
pub struct SteamIdentity {
    callback: Box<Callback>,
    mailbox: Box<CallbackMailbox>,
    steam_user: *mut c_void,
    ticket_handle: u32,
    callback_registered: bool,
    ticket: Vec<u8>,
    steam_id: String,
    error: String,
    state: State,
    owner: Option<ThreadId>,
}
impl Default for SteamIdentity {
    fn default() -> Self {
        Self::new()
    }
}
impl SteamIdentity {
    pub fn new() -> Self {
        let mailbox = Box::new(CallbackMailbox {
            responses: Mutex::new(VecDeque::new()),
        });
        let callback = Box::new(Callback {
            vtable: &CALLBACK_VTABLE,
            flags: 0,
            _padding: [0; 3],
            callback: CALLBACK_GET_AUTH_SESSION_TICKET_RESPONSE,
            mailbox: (&*mailbox) as *const CallbackMailbox,
        });
        Self {
            callback,
            mailbox,
            steam_user: std::ptr::null_mut(),
            ticket_handle: 0,
            callback_registered: false,
            ticket: Vec::new(),
            steam_id: String::new(),
            error: String::new(),
            state: State::Idle,
            owner: None,
        }
    }
    pub fn begin(&mut self) -> bool {
        if !self.claim_owner() {
            return false;
        }
        self.cancel();
        self.error.clear();
        self.steam_id.clear();
        self.state = State::Idle;
        let Some(api) = load_api() else {
            self.error = "Neodash's Steam API is unavailable".into();
            self.state = State::Failed;
            return false;
        };
        let user = unsafe { (api.get_hsteam_user)() };
        if user == 0 {
            self.error =
                "Steam has no active game session. Launch Neodash from your Steam library.".into();
            self.state = State::Failed;
            return false;
        }
        let interface = CString::new("SteamUser020").expect("literal has no nul");
        self.steam_user = unsafe { (api.find_user_interface)(user, interface.as_ptr()) };
        if self.steam_user.is_null() {
            self.error =
                "Neodash's Steam user interface is unavailable. Restart the game through Steam."
                    .into();
            self.state = State::Failed;
            return false;
        }
        if !unsafe { (api.is_logged_on)(self.steam_user) } {
            self.error = "Steam is offline. Reconnect Steam, then reopen Multiplayer.".into();
            self.state = State::Failed;
            return false;
        }
        let id = unsafe { (api.get_steam_id)(self.steam_user) };
        if id == 0 {
            self.error = "Steam did not provide a player identity".into();
            self.state = State::Failed;
            return false;
        }
        self.steam_id = id.to_string();
        unsafe {
            (api.register_callback)(
                (&mut *self.callback as *mut Callback).cast(),
                CALLBACK_GET_AUTH_SESSION_TICKET_RESPONSE,
            );
        }
        self.callback_registered = true;
        self.ticket.resize(MAX_TICKET_BYTES, 0);
        let mut size = 0u32;
        self.ticket_handle = unsafe {
            (api.get_auth_session_ticket)(
                self.steam_user,
                self.ticket.as_mut_ptr().cast(),
                MAX_TICKET_BYTES as i32,
                &mut size,
            )
        };
        if self.ticket_handle == 0 || size == 0 || size as usize > self.ticket.len() {
            unsafe {
                (api.unregister_callback)((&mut *self.callback as *mut Callback).cast());
            }
            self.callback_registered = false;
            self.ticket_handle = 0;
            self.ticket.clear();
            self.error = "Steam refused the authentication ticket".into();
            self.state = State::Failed;
            return false;
        }
        self.ticket.truncate(size as usize);
        self.state = State::Pending;
        true
    }
    pub fn begin_local_dev(&mut self, player_id: String) -> bool {
        if !self.claim_owner() {
            return false;
        }
        self.release_steam_resources();
        self.error.clear();
        self.steam_id.clear();
        if !valid_local_dev_id(&player_id) {
            self.error = "The local development identity is invalid".into();
            self.state = State::Failed;
            return false;
        }
        self.steam_id = player_id;
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let sequence = LOCAL_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        self.ticket =
            format!("runwaymp-local:{}:{}:{}", self.steam_id, nonce, sequence).into_bytes();
        self.state = State::Ready;
        true
    }
    pub fn poll(&mut self) -> State {
        if !self.on_owner_thread() {
            return State::Failed;
        }
        let mut responses = self
            .mailbox
            .responses
            .lock()
            .expect("Steam callback mailbox poisoned");
        while let Some((handle, result)) = responses.pop_front() {
            if self.state != State::Pending || handle != self.ticket_handle {
                continue;
            }
            if result == ERESULT_OK {
                self.state = State::Ready;
            } else {
                self.ticket.clear();
                self.error = "Steam rejected the authentication ticket request".into();
                self.state = State::Failed;
            }
        }
        self.state
    }
    pub fn steam_id(&self) -> String {
        if self.on_owner_thread() {
            self.steam_id.clone()
        } else {
            String::new()
        }
    }
    pub fn ticket_hex(&self) -> String {
        if !self.on_owner_thread() || self.state != State::Ready {
            return String::new();
        }
        self.ticket
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
    pub fn proof(&self) -> Vec<u8> {
        if self.on_owner_thread() && self.state == State::Ready {
            self.ticket.clone()
        } else {
            Vec::new()
        }
    }
    pub fn error(&self) -> String {
        if self.on_owner_thread() {
            self.error.clone()
        } else {
            String::new()
        }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn cancel(&mut self) {
        if self.on_owner_thread() {
            self.release_steam_resources();
        }
    }
    fn claim_owner(&mut self) -> bool {
        let current = thread::current().id();
        if let Some(owner) = self.owner {
            owner == current
        } else {
            self.owner = Some(current);
            true
        }
    }
    fn on_owner_thread(&self) -> bool {
        self.owner == Some(thread::current().id())
    }
    fn release_steam_resources(&mut self) {
        if let Some(api) = API.get() {
            if self.callback_registered {
                unsafe {
                    (api.unregister_callback)((&mut *self.callback as *mut Callback).cast());
                }
                self.callback_registered = false;
            }
            if self.ticket_handle != 0 && !self.steam_user.is_null() {
                unsafe {
                    (api.cancel_auth_ticket)(self.steam_user, self.ticket_handle);
                }
            }
        }
        self.ticket_handle = 0;
        self.mailbox
            .responses
            .lock()
            .expect("Steam callback mailbox poisoned")
            .clear();
        self.ticket.clear();
        self.steam_user = std::ptr::null_mut();
        if matches!(self.state, State::Pending | State::Ready) {
            self.state = State::Cancelled;
        }
    }
}
impl Drop for SteamIdentity {
    fn drop(&mut self) {
        self.release_steam_resources();
    }
}
static LOCAL_SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn valid_local_dev_id(value: &str) -> bool {
    (7..=32).contains(&value.len())
        && value.starts_with("local-")
        && value[6..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

#[cfg(windows)]
fn load_api() -> Option<SteamApi> {
    if let Some(api) = API.get() {
        return Some(*api);
    }
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let module_name: Vec<u16> = "steam_api64.dll\0".encode_utf16().collect();
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module.is_null() {
        return None;
    }
    unsafe fn symbol<T: Copy>(module: *mut c_void, name: &str) -> Option<T> {
        let name = CString::new(name).ok()?;
        let address = unsafe { GetProcAddress(module, name.as_ptr().cast()) }?;
        Some(unsafe { std::mem::transmute_copy(&address) })
    }
    let api = unsafe {
        SteamApi {
            find_user_interface: symbol(module, "SteamInternal_FindOrCreateUserInterface")?,
            get_hsteam_user: symbol(module, "SteamAPI_GetHSteamUser")?,
            is_logged_on: symbol(module, "SteamAPI_ISteamUser_BLoggedOn")?,
            get_steam_id: symbol(module, "SteamAPI_ISteamUser_GetSteamID")?,
            get_auth_session_ticket: symbol(module, "SteamAPI_ISteamUser_GetAuthSessionTicket")?,
            cancel_auth_ticket: symbol(module, "SteamAPI_ISteamUser_CancelAuthTicket")?,
            register_callback: symbol(module, "SteamAPI_RegisterCallback")?,
            unregister_callback: symbol(module, "SteamAPI_UnregisterCallback")?,
        }
    };
    let _ = API.set(api);
    API.get().copied()
}
#[cfg(not(windows))]
fn load_api() -> Option<SteamApi> {
    None
}

#[cfg(test)]
#[path = "../../tests/unit/services/steam.rs"]
mod tests;
