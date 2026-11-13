# RunwayMP

Experimental multiplayer for **Neodash (Unreal Engine 4.26.2)**. Unreal vehicle physics stays client-side. The Rust server owns room admission and the race lifecycle and validates reported movement.

## Platform migration

The client enters multiplayer through Neodash's **Multiplayer** menu. It connects to an operator-configured master, uses a ticket from Neodash's existing Steam session, and exposes rooms, Quick Play, parties, readiness and room controls. The host can toggle **Deleter wall** while a custom lobby is waiting. It starts on, and the lobby shows guests the current setting.

The same-PC prototype starts with the 73 tracks in Neodash's built-in campaign. It verifies each installed CSV, lets the lobby owner choose a map, and gives both clients the same six-option ballot at Results. A matching map ID or verified download alone cannot mark a client ready: Neodash must load the selected map and expose its real start actor. The local catalog is for loopback testing; a public operator must supply a reviewed catalog and production endpoint.

After elimination in One Life, press **F** to switch between the current driver's camera and **Free look**. Move the mouse to orbit the car and press **R** to switch to another racer. The mod and server both require wire protocol v12.

The separate `rust-server/` crate provides a master for authentication, rooms, parties and reservations. Each room has its own ENet worker thread. Both the server and mod depend on `protocol/` for the wire format and validation. The legacy relay remains available for protocol development.

## Build and client packaging

The mod requires Rust, the Visual Studio MSVC x64 build tools, PowerShell 7, and the SDK matching the official [UE4SS v3.0.1 release](https://github.com/UE4SS-RE/RE-UE4SS/releases/tag/v3.0.1), pinned to source commit `d935b5b23bac03b65c14ae38382b02007204cc2e`. The server builds independently of Unreal and the mod.

```powershell
./tools/package.ps1
# Close Neodash before installation:
./tools/install.ps1
```

The distributable tree is `dist/client/Mods/RunwayMP`. It contains the client `dlls/main.dll`, enabled marker and `client.json`. The server and Steam verifier helper ship separately. Replaced installation files are backed up by the installer. Existing `client.json` is preserved; the package default only seeds a new installation. Fully restart Neodash after updates; do not hot-reload the DLL during gameplay.

Provision `client.json` with the operated HTTPS master URL. The checked-in configuration deliberately leaves it blank. `allow_loopback_http` is only for explicitly configured local development. Never ship private keys, Steam server credentials or operator binaries in the client package.

Install the official UE4SS v3.0.1 runtime separately. RunwayMP's installer and `task dev` never copy `UE4SS.dll` or `dwmapi.dll`; they also preserve UE4SS settings unless a graphics override is explicitly requested. The ABI adapter is compiled against the pinned SDK; the runtime is never rebuilt or packaged.

The Rust client has passed native menu, keyboard and two-window lobby checks. See the [prototype checklist](docs/prototype-1.0.md) for the remaining live race, map travel and synchronization checks. The SDK pin remains fixed for these runs.

### Rust source and UE4SS adapter

Everything under `src/` is Rust: ENet transport, service clients, Steam identity, content cache, menu state/rendering, remote vehicles, HUD and race rules. The separate shared `protocol/` crate contains the packet types. The default feature set builds the core and offline tests without loading Unreal. `tools/build.ps1` enables `ue4ss` for the Windows x64 client DLL.

`bridge/` contains the required C++ `CppUserModBase` loader, checked reflection calls, weak object handles, game-thread dispatch and native-function hooks. It contains engine capabilities rather than menu, networking or race policy. It uses the release CRT and official v3.0.1 import library. The DLL is retained until process exit so UE4SS callback addresses cannot point into an unloaded library; updates require a complete game restart.

Rust dependencies include [rusty_enet](https://github.com/jabuwu/rusty_enet), [ureq](https://github.com/algesten/ureq), Serde, RustCrypto SHA-256 and Windows bindings. [unreal-rust](https://github.com/MaikKlein/unreal-rust) is a UE5 project plugin and cannot replace the pinned UE4SS interface in the shipped Neodash game. The existing C++ SDK stays under `SDK/`; project gameplay logic is not compiled from it. See [the client architecture](docs/client-architecture.md) for module responsibilities.

VS Code's default build task runs `tools/build.ps1`, and its test task runs Cargo. Use rust-analyzer for Rust sources. Legacy xmake/CMake/vcpkg client build files are removed.

## Operator services

```powershell
cargo build --locked --release -p runwaymp-server
cargo build --locked --release --bin steam_auth_helper
```

The operator must provide an approved catalog, a private admission key file of at least 32 bytes, and the native Steam helper path. `--role master` also requires `--advertise-host` for clients to reach the worker UDP ports. Use `--worker-base-port` and `--max-rooms` to bound the pool. Public control APIs require `--tls-cert` and `--tls-key`; a loopback HTTP listener may sit behind an HTTPS reverse proxy. See `runwaymp-server.exe --help` and the [JSON configuration example](config/server.json). To migrate an old operator file, copy its settings into the corresponding JSON keys and pass `--config` with the new path.

The helper loads only the Steam runtime explicitly named by `RUNWAYMP_STEAM_API_DLL`. It targets Neodash AppID **1514950**, as recorded in its Steam installation manifest and [official store listing](https://store.steampowered.com/app/1514950/Neodash/), validates native session tickets asynchronously and fails closed without a working Steam verification route. It uses the SDK's `SteamInternal_GameServer_Init` call layout. `RUNWAYMP_STEAM_GSLT` optionally supplies the operator's game-server login token. No guest fallback, alternate login or production credential is included.

Catalog revisions supply immutable identity, content hash, approved source and size limit, supported modes and trusted start/finish bounds. They must come from operator review and actual game integration evidence. The repository deliberately does not invent verified map coordinates or hashes.

`catalog_inventory` and `online_inventory` collect campaign and CustomServer candidates. `catalog_build` joins them to explicit reviewed metadata; its template starts unapproved. The master can host approved custom content with `--content-dir`, `--content-budget-bytes` and an optional public `--content-origin`. The client pages the full catalog and safely reclaims verified cache files as needed. See the [prototype workflow](docs/prototype-1.0.md) for commands and limits. Opt-in `capture_map_metadata` records passive singleplayer observations for review; those records do not approve maps.

For a local operator test, use `./tools/platform-local.ps1 -Start -CatalogPath <approved-catalog.json>`. The launcher builds the operator, probes the configured Steam game-server runtime and writes a loopback client configuration under `dist/platform-local`. Use `-Status` or `-Stop` to inspect or stop only its owned process. Diagnostic draft catalogs are not approved for racing. Launch Neodash through Steam to provide a live client session. Authentication logs contain bounded diagnostic categories, never ticket contents.

`task dev INSTANCES=2` requires PowerShell 7 (`pwsh`). Close Neodash first. The task installs the development client, builds the default catalog from the installed campaign CSVs, starts one loopback master, and launches the two windows. Each window receives a separate local identity so both can join while using one Steam account. Create a lobby in Multiplayer, choose a map, and join from the other window using the lobby code. A master started by the task stops after the game windows close. Use `CATALOG="C:\path\approved-catalog.json"` to override the built-in catalog.

For sync testing, set **Deleter wall** to **Off** in the lobby. Press **Ctrl+O** to open the UE4SS GUI console and select **RunwayMP Dev**. The tab shows the map, local spawn, ping, and each remote car's spawn, last update age, and actor presence. Use **Respawn at start** in Retry mode, **Teleport near player** to line up the cars, and **Log sync snapshot** to capture both clients' state in `UE4SS.log`. Enable `GuiConsoleEnabled` in your UE4SS settings if you use the console. The tab requires a development build and a loopback development session. `task deploy` installs the standard client for official servers.

For a configuration/readiness check without launching games, run `pwsh -File tools/dev.ps1 -NoLaunch`. A service started by this check is stopped on completion; an existing service remains running. `pwsh -File tests/dev_setup.ps1` exercises configuration preservation and service reuse against a running local platform using temporary game-directory fixtures.

## Validation

Rust unit tests, integration tests, smoke programs and fixtures live under
[`tests/`](tests/README.md). `src/` keeps production code and conditional links
to private unit-test modules.

The [1.0 prototype milestone](docs/prototype-1.0.md) defines the working two-player
acceptance gates. Run `pwsh -NoProfile -File tools/verify-prototype.ps1 -Native`
for repeatable automated checks and a structured report. Native game acceptance
remains a separate gate.

```powershell
cargo test --locked --workspace --all-targets
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
./tools/package.ps1
pwsh -File tests/install_runtime.ps1
git diff --check
```

The workspace tests cover the client core, protocol, admission, match state and server routes. The interoperability smoke starts a real server and two production Rust ENet clients with simulated native readiness. It does not establish live Unreal integration or production Steam authentication.

For the production Rust client relay smoke test, start the relay on unused loopback ports:

```powershell
cargo run --locked -p runwaymp-server -- --role relay --config= --enet-port=17777 --http-address=127.0.0.1:13000
# In another terminal:
cargo run --locked --bin network_smoke -- 17777
```

This tests real ENet interoperability and protocol **v12** using the production Rust client. Use matching client and server builds. The managed smoke is part of `verify-prototype` and simulates native readiness. Fresh-game acceptance is described in `tests/native_menu_smoke.md`.

## Movement and integration boundaries

- Accepted transforms drive remote ghost cars and native progress/name markers through the existing interpolation path. Cosmetics must already exist locally.
- Movement uses server arrival time, a 75,000 cm/s envelope and a shared 4,250 cm jitter allowance. Elapsed allowance is capped at half a second. Progress changes in either direction share a 0.4 allowance that refills at one track per second; unknown progress does not erase the last known value.
- Well-formed, fresh current-map movement rejections return the accepted pose reliably on channel 0, at most four times per second. Stale and wrong-map reports are ignored. Malformed reports disconnect. Movement remains unreliable; session/lifecycle control is reliable on channel 1.
- Peer traffic has a 480-packet burst / 240 packets-per-second budget and a separate 20-control burst / 5 controls-per-second budget. These are application limits; they do not prevent all transport-level denial of service.
- Managed movement/corrections carry round and spawn generations. A managed spawn must come from server metadata and pass native readiness checks. The developer relay still has an untrusted first-pose baseline and should not be exposed as the public platform.
- Content downloads use HTTPS, bounded sizes, SHA-256 and atomic installation into hash-named mod storage. Verified CSVs are staged into the native levels directory under hash-based names, with separate storage quotas. Native loading must still pass the approved start-anchor checks before readiness.
- Physics, finish detection and supported obstacle behavior remain client-side. Dynamic/procedural tracks, one-life deleter coverage, reconnect behavior and leaderboard isolation need actual multi-instance acceptance tests before release.

Unreal access and ENet updates run on the game thread through a coalesced v3.0.1 BeginPlay/ProcessEvent driver, with actor ticks as a fallback. UE4SS's worker `on_update` must not touch game objects. Retained Unreal objects use weak references or are read from their live owning widget when v3.0.1 cannot resolve a nested weak widget. `ghostCar_C.carRef` points to the local car and must never be treated as a remote actor. The mod preserves the existing checked UE4-specific spawn ABI and world-origin conversion.
