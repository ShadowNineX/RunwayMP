//! Native entry points and game-thread ownership of the Rust client.
use crate::{
    game::{
        EntityManager, NativeContentIdentity, NativeMapObserver, SPECTATOR_CAMERA_EVENT_POLICY,
        managed_restart_input, native_car_death, native_deleter_check, native_finish_event,
        spectator_camera_input,
    },
    network::NetworkManager,
    ui::MenuManager,
    unreal::{self, Object},
};
#[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
#[path = "ui/dev_tools.rs"]
mod dev_tools;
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
    RestartInput,
    SpectatorCameraInput,
    NativeDeath(Object),
    Finish(Object),
    ReturnToMainMenu,
}

struct Client {
    network: NetworkManager,
    menu: MenuManager,
    entities: EntityManager,
    observer: NativeMapObserver,
    native_content: NativeContentIdentity,
    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    dev_tools: dev_tools::GameThreadState,
    #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
    campaign_driver: Option<dev_tools::CampaignDriver>,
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
            #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
            dev_tools: dev_tools::GameThreadState::default(),
            #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
            campaign_driver: dev_tools::CampaignDriver::from_environment(),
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
                    DeferredEvent::RestartInput => self.entities.enqueue_restart_input(),
                    DeferredEvent::SpectatorCameraInput => {
                        self.entities.enqueue_spectator_camera_input()
                    }
                    DeferredEvent::NativeDeath(car) => self.entities.enqueue_native_death(car),
                    DeferredEvent::Finish(object) => self.entities.enqueue_finish(object),
                    DeferredEvent::ReturnToMainMenu => {
                        if self.network.is_managed_match() {
                            self.menu.leave_for_native_main_menu(&mut self.network);
                        }
                    }
                }
            }
        });
        if !self.failed {
            self.menu
                .protect_native_content(self.native_content.observe().as_deref());
        }
        self.menu
            .update(&mut self.network, self.entities.native_pause_open());
        #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
        if let Some(driver) = &mut self.campaign_driver {
            driver.update(&mut self.menu, &mut self.network, &mut self.entities);
        }
        #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
        self.dev_tools.update(
            &mut self.network,
            &mut self.entities,
            !self.failed && self.menu.local_dev_tools(),
        );
        if !self.failed {
            self.observer.update();
            self.entities.update(&mut self.network);
            if self.entities.take_native_menu_exit() {
                self.menu.leave_for_native_main_menu(&mut self.network);
            }
            #[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
            if let Some(driver) = &mut self.campaign_driver {
                driver.drive_staged_finish(&self.network, &self.entities);
                driver.record_spawn(&self.network, &self.entities, self.menu.dev_assignment());
            }
            let status = self.entities.game_status();
            self.menu.publish(&self.network, status);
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
    if flags & 1 != 0 && native_deleter_check(class, name) {
        // Reentrant checks can occur inside the native reset. Wait until the
        // game tick can validate the owning pawn and its replacement controller.
        return true;
    }
    if flags & SPECTATOR_CAMERA_EVENT_POLICY != 0 && spectator_camera_input(class, name) {
        return true;
    }
    if flags & 4 != 0 && managed_restart_input(class, name) {
        return true;
    }
    if flags & 2 != 0
        && class == "leaderboardManager_C"
        && name.eq_ignore_ascii_case("submitMapFinishTime")
    {
        return true;
    }
    flags & 1 != 0
        && (native_finish_event(class, name)
            || (class == "GameModeSinglePlayer_C"
                && flags & 8 == 0
                && name.eq_ignore_ascii_case("LevelReset")))
}

fn deferred_event(
    object: Object,
    class: &str,
    name: &str,
    suppress: bool,
) -> Option<DeferredEvent> {
    if suppress && spectator_camera_input(class, name) {
        Some(DeferredEvent::SpectatorCameraInput)
    } else if suppress && managed_restart_input(class, name) {
        Some(DeferredEvent::RestartInput)
    } else if !suppress
        && class == "GameModeSinglePlayer_C"
        && name.eq_ignore_ascii_case("LevelReset")
    {
        Some(DeferredEvent::NativeReset)
    } else if suppress && native_finish_event(class, name) {
        Some(DeferredEvent::Finish(object))
    } else {
        None
    }
}

fn queue_event(event: DeferredEvent) {
    EVENTS.with(|queue| {
        let mut queue = queue.borrow_mut();
        if queue.len() < 64 {
            queue.push_back(event);
        } else {
            FAULTED.store(true, Ordering::Release);
        }
    });
}

/// # Safety
/// The bridge supplies a valid NUL-terminated function name for this callback.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn runwaymp_event(handle: u64, name: *const c_char, guarded: bool) -> bool {
    if name.is_null() || SHUTDOWN.load(Ordering::Acquire) {
        return false;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else {
            return false;
        };
        if FAULTED.load(Ordering::Acquire) {
            return guarded;
        }
        let object = Object(handle);
        if name == "ActuallyReturnToMenu" && object.class_name() == "pauseMenuWidget_C" {
            queue_event(DeferredEvent::ReturnToMainMenu);
            return false;
        }
        CLIENT.with(|state| match state.try_borrow_mut() {
            Ok(mut state) => state.as_mut().is_some_and(|client| {
                client.menu.on_event(object, name) || client.entities.on_event(object, name)
            }),
            Err(_) => {
                let class = object.class_name();
                let flags = unreal::event_policy();
                let suppress = busy_suppression(&class, name, flags);
                if flags & 4 != 0 && native_car_death(&class, name) {
                    queue_event(DeferredEvent::NativeDeath(object));
                }
                if let Some(event) = deferred_event(object, &class, name, suppress) {
                    queue_event(event);
                }
                suppress
            }
        })
    }))
    .unwrap_or_else(|_| {
        FAULTED.store(true, Ordering::Release);
        guarded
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

#[cfg(all(feature = "dev-tools", feature = "ue4ss"))]
#[unsafe(no_mangle)]
extern "C" fn runwaymp_debug_tab_enabled() -> bool {
    std::panic::catch_unwind(|| {
        MOD_ROOT
            .get()
            .is_some_and(|root| crate::ui::dev_tab_configured(root))
    })
    .unwrap_or(false)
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
