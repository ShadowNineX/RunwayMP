# Neodash (RunwayMP) Modding Rules & Quirks Guide

This document captures repository-specific quirks, memory safety guidelines, UMG property names, and runtime behaviors for Neodash / RunwayMP mod development. Refer to this document before making changes to avoid known pitfalls or regression loops.

---

## 1. Game Environment & Paths

- **UE4SS runtime pin**: Use the official `v3.0.1` release only: https://github.com/UE4SS-RE/RE-UE4SS/releases/tag/v3.0.1 (source commit `d935b5b23bac03b65c14ae38382b02007204cc2e`). Do not advance the SDK to main or an experimental build without an explicit user request.
- **Runtime ownership**: RunwayMP packaging, deployment and dev tasks must never copy or replace `UE4SS.dll` or proxy DLLs such as `dwmapi.dll`. The user installs the pinned official runtime separately. Build the Rust client and C++ ABI adapter against the matching release SDK/import library; do not claim ABI compatibility from a build against newer headers.
- **Client language**: Keep all client code in `src/` in Rust. C++ in `bridge/` exposes generic checked UE4SS capabilities; gameplay, menus, networking and service policy stay in Rust. The SDK remains third-party C++. Cargo is the client build. Keep CustomServer code outside this multiplayer repository.
- **Game-thread driver**: Use only v3.0.1 hooks. The ABI adapter captures the game thread from BeginPlay/actor ticks and coalesces updates. Worker `on_update` must never access UObjects. Rust HTTP/content workers exchange copied data with the game thread.

- **Game Executable**: `G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64\Runway-Win64-Shipping.exe`
- **Root Launcher**: `G:\SteamLibrary\steamapps\common\Neodash\Runway.exe`
- **Steam App ID**: `1514950`
- **FModel Asset Exports**: `C:\Programs\FModel\Output\Exports\Runway\Content`
- **UE4SS Log File**: `G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64\UE4SS.log`
- **Mod Installation Path**: `G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64\Mods\RunwayMP`

---

## 2. Main Menu UMG Widget Hierarchy & Exact Property Names

Discovered from FModel JSON asset exports (`C:\Programs\FModel\Output\Exports\Runway\Content\mainMenu\mainMenuWidget.json`):

- **Main Menu Widget Class**: `mainMenuWidget_C`
- **HUD Class**: `HUD_MainMenu_C` (holds property `activeMenuWidget`)
- **Vertical Container Box**: `VerticalBox_158` (`UVerticalBox*`)
- **Vertical Box Slot Padding**: Neodash buttons use negative slot padding (`Top: -50.0f, Bottom: -50.0f`) to overlap button banners tightly. Calling `AddChildToVerticalBox` gives default `0.0f` padding, adding ~100px vertical space and pulling the menu down. Always set slot padding via `slot_obj->SetPadding(FMargin{0.0f, -50.0f, 0.0f, -50.0f})`.
- **Custom Button Template Property**: **`settings`** (**Exact case: LOWERCASE `s`**, NOT `Settings`!)
- **Other Button Properties**:
  - `settings` (`customButton_C*`)
  - `exitGame` (`customButton_C*`)
  - `newCampaignButton` (`customButton_C*`)
  - `onlineLevels` (`customButton_C*`)
  - `levelEditor` (`customButton_C*` — lowercase `l`!)
  - `shop` (`customButton_C*`)
  - `credits` (`customButton_C*`)
- **Text Label Property**: `displayedText` (`UTextBlock*`) inside `customButton_C`. Modify using `SetText(FText("RUNWAY MP"))`.

---

## 3. RE-UE4SS Memory & Reflection Safety Rules

### Property Dereferencing
- **NEVER** use raw container pointer casting (e.g., `*prop->ContainerPtrToValuePtr<UObject**>(container)`). Direct dereferencing causes Access Violation crashes (0xC0000005) during level transitions when unpopulated.
- **ALWAYS** use virtual method property access:
  ```cpp
  auto obj_prop = static_cast<RC::Unreal::FObjectProperty*>(prop);
  auto val_ptr = obj_prop->ContainerPtrToValuePtr<void>(container_obj);
  if (val_ptr) {
      auto target_obj = obj_prop->GetObjectPropertyValue(val_ptr);
      ...
  }
  ```

### Object Searching
- **NEVER** iterate `GUObjectArray` via raw `ForEachUObject` without safe SEH exception handling or throttling. `GUObjectArray` contains objects pending garbage collection (`RF_BeginDestroyed`), which crash if methods like `GetClassPrivate()` are called directly.
- **ALWAYS** use safe API methods: `RC::Unreal::UObjectGlobals::FindFirstOf(STR("mainMenuWidget_C"))` or `FindFirstOf(STR("HUD_MainMenu_C"))`.
- **Throttle Update Frequency**: Limit polling loops inside `on_update()` to once every 30–60 frames (0.5s–1.0s) to prevent main thread CPU lag during map level streaming (`MainMenuMap`).

### Thread Re-Entrancy
- **ALWAYS** scope `on_update()` with a `thread_local` guard:
  ```cpp
  static thread_local bool b_in_update = false;
  if (b_in_update) return;
  b_in_update = true;
  struct ScopeGuard { bool& f; ScopeGuard(bool& flag) : f(flag) {} ~ScopeGuard() { f = false; } } guard(b_in_update);
  ```
  *Note: Do not use plain `static bool` without `thread_local`, as MSVC C++ SEH exceptions can bypass destructor unwinding and lock `b_in_update` to `true` permanently.*

---

## 4. Steam DRM & Game Launch Behavior

- Launching `Runway-Win64-Shipping.exe` directly via command line without Steam ownership context triggers `SteamAPI_RestartAppIfNecessary(1514950)`. This causes the direct executable to call `ExitProcess(0)` (graceful exit, no crash dump).
- **Correct Launch Procedure**:
  - Write `1514950` to `steam_appid.txt` in `G:\SteamLibrary\steamapps\common\Neodash\Runway\Binaries\Win64\`.
  - Launch via `G:\SteamLibrary\steamapps\common\Neodash\Runway.exe` or `steam://rungameid/1514950`.

---

## 5. Rust Client and ABI Adapter

- Keep Unreal calls behind `src/unreal.rs`; opaque handles use weak object identity and must be validated after map travel.
- Reflected parameter storage, including strings, structs and arrays, is initialized and destroyed by the matching SDK. Use scoped `CallFrame` values for temporary reflected data; do not expose raw parameter pointers to Rust.
- Catch Rust panics before crossing the C ABI. The adapter contains SEH faults before returning to Rust. A fault stops synchronization and requires a complete game restart.
- Do not hot-reload or unload the client during gameplay. Callback code remains resident until process exit; UObject cleanup runs on the game thread.
