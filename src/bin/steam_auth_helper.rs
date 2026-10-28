//! Isolated Steam game-server ticket validator. Never print request data.
use libloading::Library;
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::{CString, OsStr, c_char, c_void},
    io::{self, BufRead, Read},
    process, ptr, thread,
    time::{Duration, Instant},
};

const APP_ID: u32 = 1_514_950;
const VALIDATE_AUTH_TICKET_RESPONSE: i32 = 143;
const MAX_REQUEST_BYTES: usize = 64 << 10;
const MAX_TICKET_BYTES: usize = 8192;

#[derive(Deserialize)]
struct Request {
    ticket: String,
    claimed_steam_id: String,
}
#[derive(Serialize)]
struct Response {
    valid: bool,
    steam_id: String,
    error: String,
}

fn reply(valid: bool, steam_id: String, error: impl Into<String>) {
    let value = Response {
        valid,
        steam_id,
        error: error.into(),
    };
    println!(
        "{}",
        serde_json::to_string(&value).unwrap_or_else(|_| {
            r#"{"valid":false,"steam_id":"","error":"response encoding failed"}"#.into()
        })
    );
}
fn valid_steam_id(value: &str) -> bool {
    value.len() == 17 && value.starts_with("7656119") && value.bytes().all(|c| c.is_ascii_digit())
}
fn b64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    if text.is_empty()
        || text.len() > MAX_TICKET_BYTES.div_ceil(3) * 4
        || !text.len().is_multiple_of(4)
    {
        return None;
    }
    let mut output = Vec::with_capacity(text.len() / 4 * 3);
    for (index, q) in text.as_bytes().as_chunks::<4>().0.iter().enumerate() {
        let pad2 = q[2] == b'=';
        let pad3 = q[3] == b'=';
        if (pad2 && !pad3) || ((pad2 || pad3) && index + 1 != text.len() / 4) {
            return None;
        }
        let (a, b, c, d) = (
            b64_value(q[0])?,
            b64_value(q[1])?,
            if pad2 { 0 } else { b64_value(q[2])? },
            if pad3 { 0 } else { b64_value(q[3])? },
        );
        output.push((a << 2) | (b >> 4));
        if !pad2 {
            output.push((b << 4) | (c >> 2));
        }
        if !pad3 {
            output.push((c << 6) | d);
        }
    }
    (!output.is_empty() && output.len() <= MAX_TICKET_BYTES).then_some(output)
}
fn parse_port(text: &str, fallback: u16) -> u16 {
    text.parse::<u16>().unwrap_or(fallback)
}
fn port(key: &str, fallback: u16) -> u16 {
    env::var(key)
        .ok()
        .map_or(fallback, |s| parse_port(&s, fallback))
}

type InitServer = unsafe extern "system" fn(u32, u16, u16, u16, i32, *const c_char) -> bool;
type VoidFn = unsafe extern "system" fn();
type GetUser = unsafe extern "system" fn() -> i32;
type FindInterface = unsafe extern "system" fn(i32, *const c_char) -> *mut c_void;
type BeginAuth = unsafe extern "system" fn(*mut c_void, *const c_void, i32, u64) -> i32;
type EndAuth = unsafe extern "system" fn(*mut c_void, u64);
type LoggedOn = unsafe extern "system" fn(*mut c_void) -> bool;
type TextFn = unsafe extern "system" fn(*mut c_void, *const c_char);
type BoolFn = unsafe extern "system" fn(*mut c_void, bool);
type SimpleFn = unsafe extern "system" fn(*mut c_void);
type AppIdFn = unsafe extern "system" fn(*mut c_void) -> u32;
type CallbackFn = unsafe extern "system" fn(*mut c_void, i32);
type UnregisterFn = unsafe extern "system" fn(*mut c_void);

struct SteamApi {
    _library: Library,
    init: InitServer,
    shutdown: VoidFn,
    callbacks: VoidFn,
    user: GetUser,
    find: FindInterface,
    begin: BeginAuth,
    end: EndAuth,
    logged_on: LoggedOn,
    log_on: TextFn,
    anonymous: SimpleFn,
    heartbeats: BoolFn,
    product: TextFn,
    mod_dir: TextFn,
    description: TextFn,
    dedicated: BoolFn,
    app_id: AppIdFn,
    register: CallbackFn,
    unregister: UnregisterFn,
}
impl SteamApi {
    unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, libloading::Error> {
        Ok(*unsafe { library.get::<T>(name) }?)
    }
    fn load(path: &OsStr) -> Option<Self> {
        let library = unsafe { Library::new(path) }.ok()?;
        unsafe {
            Some(Self {
                init: Self::symbol(&library, b"SteamInternal_GameServer_Init\0").ok()?,
                shutdown: Self::symbol(&library, b"SteamGameServer_Shutdown\0").ok()?,
                callbacks: Self::symbol(&library, b"SteamGameServer_RunCallbacks\0").ok()?,
                user: Self::symbol(&library, b"SteamGameServer_GetHSteamUser\0").ok()?,
                find: Self::symbol(&library, b"SteamInternal_FindOrCreateGameServerInterface\0")
                    .ok()?,
                begin: Self::symbol(&library, b"SteamAPI_ISteamGameServer_BeginAuthSession\0")
                    .ok()?,
                end: Self::symbol(&library, b"SteamAPI_ISteamGameServer_EndAuthSession\0").ok()?,
                logged_on: Self::symbol(&library, b"SteamAPI_ISteamGameServer_BLoggedOn\0").ok()?,
                log_on: Self::symbol(&library, b"SteamAPI_ISteamGameServer_LogOn\0").ok()?,
                anonymous: Self::symbol(&library, b"SteamAPI_ISteamGameServer_LogOnAnonymous\0")
                    .ok()?,
                heartbeats: Self::symbol(&library, b"SteamAPI_ISteamGameServer_EnableHeartbeats\0")
                    .ok()?,
                product: Self::symbol(&library, b"SteamAPI_ISteamGameServer_SetProduct\0").ok()?,
                mod_dir: Self::symbol(&library, b"SteamAPI_ISteamGameServer_SetModDir\0").ok()?,
                description: Self::symbol(
                    &library,
                    b"SteamAPI_ISteamGameServer_SetGameDescription\0",
                )
                .ok()?,
                dedicated: Self::symbol(
                    &library,
                    b"SteamAPI_ISteamGameServer_SetDedicatedServer\0",
                )
                .ok()?,
                app_id: Self::symbol(&library, b"SteamAPI_ISteamUtils_GetAppID\0").ok()?,
                register: Self::symbol(&library, b"SteamAPI_RegisterCallback\0").ok()?,
                unregister: Self::symbol(&library, b"SteamAPI_UnregisterCallback\0").ok()?,
                _library: library,
            })
        }
    }
}
struct ServerGuard<'a> {
    api: &'a SteamApi,
    initialized: bool,
}
impl Drop for ServerGuard<'_> {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { (self.api.shutdown)() };
        }
    }
}

type CallbackRun = unsafe extern "system" fn(*mut TicketCallback, *mut c_void);
type CallbackRunEx = unsafe extern "system" fn(*mut TicketCallback, *mut c_void, bool, u64);
type CallbackSize = unsafe extern "system" fn(*mut TicketCallback) -> i32;
#[repr(C)]
struct CallbackVtable {
    run: CallbackRun,
    run_ex: CallbackRunEx,
    size: CallbackSize,
}
#[repr(C)]
struct TicketCallback {
    vtable: *const CallbackVtable,
    flags: u8,
    pad: [u8; 3],
    callback: i32,
    expected: u64,
    received: bool,
    accepted: bool,
    response: i32,
}
unsafe extern "system" fn callback_run(this: *mut TicketCallback, data: *mut c_void) {
    if this.is_null() || data.is_null() {
        return;
    }
    let raw = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), 12) };
    let id = u64::from_ne_bytes(raw[..8].try_into().expect("fixed callback data"));
    let status = i32::from_ne_bytes(raw[8..].try_into().expect("fixed callback data"));
    let callback = unsafe { &mut *this };
    if id == callback.expected {
        callback.received = true;
        callback.response = status;
        callback.accepted = status == 0;
    }
}
unsafe extern "system" fn callback_run_ex(
    this: *mut TicketCallback,
    data: *mut c_void,
    _: bool,
    _: u64,
) {
    unsafe { callback_run(this, data) }
}
unsafe extern "system" fn callback_size(_: *mut TicketCallback) -> i32 {
    24
}
static CALLBACK_VTABLE: CallbackVtable = CallbackVtable {
    run: callback_run,
    run_ex: callback_run_ex,
    size: callback_size,
};
impl TicketCallback {
    fn new(expected: u64) -> Self {
        Self {
            vtable: &CALLBACK_VTABLE,
            flags: 2,
            pad: [0; 3],
            callback: VALIDATE_AUTH_TICKET_RESPONSE,
            expected,
            received: false,
            accepted: false,
            response: -1,
        }
    }
}
struct AuthGuard<'a> {
    api: &'a SteamApi,
    server: *mut c_void,
    id: u64,
    callback: *mut TicketCallback,
    registered: bool,
    begun: bool,
}
impl Drop for AuthGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            if self.begun {
                (self.api.end)(self.server, self.id);
            }
            if self.registered {
                (self.api.unregister)(self.callback.cast());
            }
        }
    }
}

fn read_request() -> Result<Request, &'static str> {
    let mut line = Vec::with_capacity(MAX_REQUEST_BYTES + 1);
    if io::stdin()
        .lock()
        .take((MAX_REQUEST_BYTES + 1) as u64)
        .read_until(b'\n', &mut line)
        .is_err()
        || line.len() > MAX_REQUEST_BYTES
    {
        return Err("invalid request");
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    let request = serde_json::from_slice::<Request>(&line).map_err(|_| "invalid request")?;
    if !valid_steam_id(&request.claimed_steam_id) {
        return Err("invalid request");
    }
    if decode_base64(&request.ticket).is_none() {
        return Err("invalid ticket");
    }
    Ok(request)
}
fn c(text: &str) -> CString {
    CString::new(text).expect("literal has no nul")
}
fn run() -> i32 {
    let mut args = env::args_os();
    let _ = args.next();
    let argument = args.next();
    let Some(argument) = argument.filter(|_| args.next().is_none()) else {
        reply(false, String::new(), "invalid invocation");
        return 2;
    };
    let probe = argument == "--probe-login";
    if !probe && argument != "--runwaymp-steam-auth-json" {
        reply(false, String::new(), "invalid invocation");
        return 2;
    }
    let request = if probe {
        None
    } else {
        match read_request() {
            Ok(v) => Some(v),
            Err(e) => {
                reply(false, String::new(), e);
                return 2;
            }
        }
    };
    // Edition 2024 makes process environment mutation unsafe; this occurs before any helper thread starts.
    unsafe {
        env::set_var("SteamAppId", APP_ID.to_string());
        env::set_var("SteamGameId", APP_ID.to_string());
    }
    let Some(path) = env::var_os("RUNWAYMP_STEAM_API_DLL").filter(|p| !p.is_empty()) else {
        reply(
            false,
            String::new(),
            "Steam game-server runtime unavailable",
        );
        return 1;
    };
    let Some(api) = SteamApi::load(&path) else {
        reply(
            false,
            String::new(),
            "Steam game-server runtime unavailable",
        );
        return 1;
    };
    let mut guard = ServerGuard {
        api: &api,
        initialized: false,
    };
    if !unsafe {
        (api.init)(
            0,
            port("RUNWAYMP_STEAM_PORT", 27015),
            port("RUNWAYMP_STEAM_GAME_PORT", 27016),
            port("RUNWAYMP_STEAM_QUERY_PORT", 27017),
            3,
            c("1.0.0.0").as_ptr(),
        )
    } {
        reply(
            false,
            String::new(),
            "Steam game-server initialization failed",
        );
        return 1;
    }
    guard.initialized = true;
    let user = unsafe { (api.user)() };
    let server = unsafe { (api.find)(user, c("SteamGameServer013").as_ptr()) };
    if server.is_null() {
        reply(false, String::new(), "Steam game-server interface mismatch");
        return 1;
    }
    let utils = unsafe { (api.find)(user, c("SteamUtils009").as_ptr()) };
    if utils.is_null() || unsafe { (api.app_id)(utils) } != APP_ID {
        reply(
            false,
            String::new(),
            "Steam game-server runtime app ID mismatch",
        );
        return 1;
    }
    let app = c(&APP_ID.to_string());
    unsafe {
        (api.product)(server, app.as_ptr());
        (api.mod_dir)(server, c("Runway").as_ptr());
        (api.description)(server, c("Neodash RunwayMP").as_ptr());
        (api.dedicated)(server, true);
        (api.heartbeats)(server, false);
    }
    if let Some(gslt) = env::var_os("RUNWAYMP_STEAM_GSLT").filter(|v| !v.is_empty()) {
        let token = CString::new(gslt.to_string_lossy().as_bytes()).expect("GSLT has no nul");
        unsafe { (api.log_on)(server, token.as_ptr()) };
    } else {
        unsafe { (api.anonymous)(server) };
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while !unsafe { (api.logged_on)(server) } && Instant::now() < deadline {
        unsafe { (api.callbacks)() };
        thread::sleep(Duration::from_millis(10));
    }
    if !unsafe { (api.logged_on)(server) } {
        reply(false, String::new(), "Steam game-server login timed out");
        return 1;
    }
    if probe {
        println!(r#"{{"runtime_ready":true,"logged_on":true,"app_id":{APP_ID}}}"#);
        return 0;
    }
    let request = request.expect("non-probe has request");
    let ticket = decode_base64(&request.ticket).expect("validated ticket");
    let id = request
        .claimed_steam_id
        .parse::<u64>()
        .expect("validated id");
    let mut callback = TicketCallback::new(id);
    unsafe {
        (api.register)(
            ptr::from_mut(&mut callback).cast(),
            VALIDATE_AUTH_TICKET_RESPONSE,
        )
    };
    let mut auth = AuthGuard {
        api: &api,
        server,
        id,
        callback: ptr::from_mut(&mut callback),
        registered: true,
        begun: false,
    };
    let begin = unsafe { (api.begin)(server, ticket.as_ptr().cast(), ticket.len() as i32, id) };
    if begin != 0 {
        drop(auth);
        reply(
            false,
            String::new(),
            format!("Steam BeginAuthSession rejected ticket (code {begin})"),
        );
        return 1;
    }
    auth.begun = true;
    let deadline = Instant::now() + Duration::from_secs(4);
    while !callback.received && Instant::now() < deadline {
        unsafe { (api.callbacks)() };
        thread::sleep(Duration::from_millis(10));
    }
    let (received, accepted, status) = (callback.received, callback.accepted, callback.response);
    drop(auth);
    if !received {
        reply(false, String::new(), "Steam ticket validation timed out");
        return 1;
    }
    if !accepted {
        reply(
            false,
            String::new(),
            format!("Steam ticket validation rejected (code {status})"),
        );
        return 1;
    }
    reply(true, request.claimed_steam_id, String::new());
    0
}
fn main() {
    process::exit(run());
}
#[cfg(test)]
#[path = "../../tests/unit/bin/steam_auth_helper.rs"]
mod tests;
