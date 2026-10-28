//! Native entry points and game-thread ownership of the Rust client.
use crate::{
    game::{EntityManager, NativeContentIdentity, NativeMapObserver},
    network::NetworkManager,
    ui::MenuManager,
    unreal::{self, Object},
};
#[cfg(feature = "ue4ss")]
use std::ffi::c_void;
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::{CStr, c_char},
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

static MOD_ROOT: OnceLock<PathBuf> = OnceLock::new();
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_DONE: AtomicBool = AtomicBool::new(false);
static FAULTED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
    static EVENTS: RefCell<VecDeque<DeferredEvent>> = const { RefCell::new(VecDeque::new()) };
}

enum DeferredEvent {
    NativeReset,
    RetryOrDeath,
    Finish,
    RaceMenu,
}

struct Client {
    network: NetworkManager,
    menu: MenuManager,
    entities: EntityManager,
    observer: NativeMapObserver,
    native_content: NativeContentIdentity,
    failed: bool,
}
impl Client {
    fn new() -> Self {
        let mod_root = MOD_ROOT.get().cloned().unwrap_or_else(mod_directory);
        unreal::log("Rust game-thread client initialized.");
        Self {
            network: NetworkManager::default(),
            menu: MenuManager::new(mod_root.clone()),
            entities: EntityManager::new(),
            observer: NativeMapObserver::new(mod_root),
            native_content: NativeContentIdentity::default(),
            failed: false,
        }
    }
    fn update(&mut self) {
        if FAULTED.load(Ordering::Acquire) && !self.failed {
            self.failed = true;
            EVENTS.with(|queue| queue.borrow_mut().clear());
            self.observer.shutdown();
            self.entities.fault_cleanup();
            self.network.shutdown();
            self.menu
                .report_fault("Unreal integration failed. Restart Neodash before reconnecting.");
        }
        EVENTS.with(|queue| {
            while let Some(event) = queue.borrow_mut().pop_front() {
                match event {
                    DeferredEvent::NativeReset => self.entities.on_local_restart(),
                    DeferredEvent::RetryOrDeath => self.entities.enqueue_retry_or_death(),
                    DeferredEvent::Finish => self.entities.enqueue_finish(),
                    DeferredEvent::RaceMenu => self.entities.enqueue_race_menu_toggle(),
                }
            }
        });
        if !self.failed {
            self.menu
                .protect_native_content(self.native_content.observe().as_deref());
        }
        self.menu.update(&mut self.network);
        if !self.failed {
            self.observer.update();
            self.entities.update(&mut self.network);
            if self.entities.take_race_menu_toggle() {
                self.menu.toggle_race_menu();
            }
            let status = self.entities.game_status();
            self.menu.publish(
                &self.network,
                &status.level_name,
                status.remote_visible_count,
                &status.status,
            );
        }
    }
    fn shutdown(&mut self) {
        self.observer.shutdown();
        self.entities.shutdown();
        self.network.shutdown();
        self.menu.shutdown();
        unreal::set_event_policy(0);
        unreal::unhook_all();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn runwaymp_tick(_: u64) {
    let update = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        CLIENT.with(|state| {
            let Ok(mut state) = state.try_borrow_mut() else {
                return;
            };
            if SHUTDOWN.load(Ordering::Acquire) {
                if let Some(mut client) = state.take() {
                    client.shutdown();
                }
                SHUTDOWN_DONE.store(true, Ordering::Release);
                return;
            }
            state.get_or_insert_with(Client::new).update();
        });
    }));
    if update.is_err() {
        FAULTED.store(true, Ordering::Release);
        unreal::log(
            "[RunwayMP] Rust integration panic: synchronization stopped; restart Neodash.\n",
        );
    }
}

fn busy_suppression(class: &str, name: &str, flags: u32) -> bool {
    if flags & 2 != 0
        && class == "leaderboardManager_C"
        && name.eq_ignore_ascii_case("submitMapFinishTime")
    {
        return true;
    }
    flags & 1 != 0
        && ((class == "GameModeSinglePlayer_C"
            && (name.eq_ignore_ascii_case("playerMapFinish")
                || (flags & 8 == 0 && name.eq_ignore_ascii_case("LevelReset"))))
            || (flags & 4 != 0
                && class == "PC_MainMenu_C"
                && name.eq_ignore_ascii_case("InpActEvt_pause_K2Node_InputActionEvent_1")))
}

fn deferred_event(class: &str, name: &str, suppress: bool) -> Option<DeferredEvent> {
    if class == "GameModeSinglePlayer_C" && name.eq_ignore_ascii_case("LevelReset") {
        Some(if suppress {
            DeferredEvent::RetryOrDeath
        } else {
            DeferredEvent::NativeReset
        })
    } else if suppress
        && class == "GameModeSinglePlayer_C"
        && name.eq_ignore_ascii_case("playerMapFinish")
    {
        Some(DeferredEvent::Finish)
    } else if suppress
        && class == "PC_MainMenu_C"
        && name.eq_ignore_ascii_case("InpActEvt_pause_K2Node_InputActionEvent_1")
    {
        Some(DeferredEvent::RaceMenu)
    } else {
        None
    }
}

/// # Safety
/// The bridge supplies a valid NUL-terminated function name for this callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn runwaymp_event(handle: u64, name: *const c_char) -> bool {
    if name.is_null() || SHUTDOWN.load(Ordering::Acquire) {
        return false;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else {
            return false;
        };
        let object = Object(handle);
        CLIENT.with(|state| match state.try_borrow_mut() {
            Ok(mut state) => state.as_mut().is_some_and(|client| {
                client.menu.on_event(object, name) || client.entities.on_event(object, name)
            }),
            Err(_) => {
                let class = object.class_name();
                let suppress = busy_suppression(&class, name, unreal::event_policy());
                if let Some(event) = deferred_event(&class, name, suppress) {
                    EVENTS.with(|queue| {
                        let mut queue = queue.borrow_mut();
                        if queue.len() < 64 {
                            queue.push_back(event);
                        } else {
                            FAULTED.store(true, Ordering::Release);
                        }
                    });
                }
                suppress
            }
        })
    }))
    .unwrap_or_else(|_| {
        FAULTED.store(true, Ordering::Release);
        false
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn runwaymp_fault() {
    FAULTED.store(true, Ordering::Release);
}
#[unsafe(no_mangle)]
pub extern "C" fn runwaymp_shutdown() {
    SHUTDOWN.store(true, Ordering::Release);
}
#[unsafe(no_mangle)]
pub extern "C" fn runwaymp_shutdown_complete() -> bool {
    SHUTDOWN_DONE.load(Ordering::Acquire)
}

#[cfg(feature = "ue4ss")]
unsafe extern "C" {
    fn rm_start() -> *mut c_void;
    fn rm_uninstall(mod_object: *mut c_void);
}

#[cfg(feature = "ue4ss")]
#[unsafe(no_mangle)]
pub extern "C" fn start_mod() -> *mut c_void {
    SHUTDOWN.store(false, Ordering::Release);
    SHUTDOWN_DONE.store(false, Ordering::Release);
    FAULTED.store(false, Ordering::Release);
    let _ = MOD_ROOT.set(mod_directory());
    unsafe { rm_start() }
}
/// # Safety
/// `mod_object` must be the live pointer returned by this DLL's `start_mod`.
#[cfg(feature = "ue4ss")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn uninstall_mod(mod_object: *mut c_void) {
    unsafe { rm_uninstall(mod_object) }
}

fn mod_directory() -> PathBuf {
    #[cfg(all(windows, feature = "ue4ss"))]
    {
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            GetModuleFileNameW, GetModuleHandleExW,
        };
        let mut module = std::ptr::null_mut();
        let mut path = [0u16; 32768];
        let found = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                start_mod as *const () as *const u16,
                &mut module,
            )
        };
        if found != 0 {
            let count = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) }
                as usize;
            if count > 0 && count < path.len() {
                let path = PathBuf::from(String::from_utf16_lossy(&path[..count]));
                if let Some(root) = path.parent().and_then(|p| p.parent()) {
                    return root.to_owned();
                }
            }
        }
    }
    PathBuf::from("Mods/RunwayMP")
}

#[cfg(test)]
#[path = "../tests/unit/runtime.rs"]
mod tests;
