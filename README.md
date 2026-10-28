# RunwayMP

Experimental multiplayer for **Neodash (Unreal Engine 4.26.2)**. Unreal vehicle physics stays client-side. Go services own room admission and race lifecycle and validate reported movement; they do not simulate Unreal physics or provide cheat-proof ranked results.

## Platform migration

The client now enters multiplayer through a native **Multiplayer** menu. The player-facing ImGui tab and local-host controls have been removed. The native shell connects to an operator-configured master, uses a ticket from Neodash's existing Steam session, and exposes rooms, Quick Play, parties, readiness and room controls. HTTP runs away from Unreal; session generations discard late responses after leaving. Singleplayer does not initiate RunwayMP authentication or connections.

**This is an integration build, not a public-ready multiplayer release.** No production endpoint or approved playable catalog is supplied. Campaign CSV verification, custom CSV staging and the native level-loader route are implemented; native travel still needs live acceptance. A matching map ID or verified download alone cannot mark a client ready. The C++ predecessor's menu entry, spacing, paging, return path, Steam authentication and private lobby creation were exercised in-game. Those results do not qualify the Rust client. Fresh menu, synchronized start, reset/deleter and finish checks are required. Relay and worker tests do not establish those game integrations.

The backend adds a master role for authenticated identity, directory, parties, reservations and operated rooms, with a bounded pool of separate Go worker processes. Clients cannot register arbitrary server endpoints or become gameplay authorities in managed rooms. The legacy relay remains available for protocol development only.

## Build and client packaging

Requires Rust, the Visual Studio MSVC x64 build tools, PowerShell 7, and the SDK matching the official [UE4SS v3.0.1 release](https://github.com/UE4SS-RE/RE-UE4SS/releases/tag/v3.0.1), pinned to source commit `d935b5b23bac03b65c14ae38382b02007204cc2e`. Development builds from main are unsupported. Go is needed to build the operator services, not to package a client.

```powershell
./tools/package.ps1
# Close Neodash before installation:
./tools/install.ps1
```

The distributable tree is `dist/client/Mods/RunwayMP`. It contains the client `dlls/main.dll`, enabled marker and `client.json`; it does not include a Go server or Steam verifier helper. Replaced installation files are backed up by the installer. Existing `client.json` is preserved; the package default only seeds a new installation. Fully restart Neodash after updates; do not hot-reload the DLL during gameplay.

Provision `client.json` with the operated HTTPS master URL. The checked-in configuration deliberately leaves it blank. `allow_loopback_http` is only for explicitly configured local development. Never ship private keys, Steam server credentials or operator binaries in the client package.

Install the official UE4SS v3.0.1 runtime separately. RunwayMP's installer and `task dev` never copy `UE4SS.dll` or `dwmapi.dll`; they also preserve UE4SS settings unless a graphics override is explicitly requested. The ABI adapter is compiled against the pinned SDK; the runtime is never rebuilt or packaged.

The client core is Rust. The C++ predecessor's menu was exercised in two local game windows; that evidence does not qualify the Rust migration. The Rust client requires a fresh UE4SS menu test and live two-player race acceptance, including travel, spawn, reset, finish, collision and object lifetime behavior. Do not move the submodule to main to bypass this validation.

### Rust source and UE4SS adapter

Everything under `src/` is Rust: protocol, ENet transport, service clients, Steam identity, content cache, menu state/rendering, remote vehicles, HUD and race rules. Cargo owns the build and lockfile. The default feature set builds the core and offline tests without loading Unreal. `tools/build.ps1` enables `ue4ss` for the Windows x64 client DLL.

`bridge/` contains the required C++ `CppUserModBase` loader, checked reflection calls, weak object handles, game-thread dispatch and native-function hooks. It contains engine capabilities rather than menu, networking or race policy. It uses the release CRT and official v3.0.1 import library. The DLL is retained until process exit so UE4SS callback addresses cannot point into an unloaded library; updates require a complete game restart.

Rust dependencies include [rusty_enet](https://github.com/jabuwu/rusty_enet), [ureq](https://github.com/algesten/ureq), Serde, RustCrypto SHA-256 and Windows bindings. [unreal-rust](https://github.com/MaikKlein/unreal-rust) is a UE5 project plugin and cannot replace the pinned UE4SS interface in the shipped Neodash game. The existing C++ SDK stays under `SDK/`; project gameplay logic is not compiled from it. See [the client architecture](docs/client-architecture.md) for module responsibilities.

VS Code's default build task runs `tools/build.ps1`, and its test task runs Cargo. Use rust-analyzer for Rust sources. Legacy xmake/CMake/vcpkg client build files are removed.

## Operator services

```powershell
cd server
go build -o ../dist/operator/runwaymp.exe .
cd ..
cargo build --locked --release --bin steam_auth_helper
```

The operator must provide an approved catalog, a private admission key file of at least 32 bytes, and the native Steam helper path. `--role master` also requires `--advertise-host` for clients to reach the worker UDP ports. Use `--worker-base-port` and `--max-rooms` to bound the pool. Public control APIs require `--tls-cert` and `--tls-key`; a loopback HTTP listener may sit behind an HTTPS reverse proxy. See `runwaymp.exe --help` for configuration flags.

The helper loads only the Steam runtime explicitly named by `RUNWAYMP_STEAM_API_DLL`. It targets Neodash AppID **1514950**, as recorded in its Steam installation manifest and [official store listing](https://store.steampowered.com/app/1514950/Neodash/), validates native session tickets asynchronously and fails closed without a working Steam verification route. It uses the SDK's `SteamInternal_GameServer_Init` call layout. `RUNWAYMP_STEAM_GSLT` optionally supplies the operator's game-server login token. No guest fallback, alternate login or production credential is included.

Catalog revisions supply immutable identity, content hash, approved source and size limit, supported modes and trusted start/finish bounds. They must come from operator review and actual game integration evidence. The repository deliberately does not invent verified map coordinates or hashes.

`catalog_inventory` and `online_inventory` collect campaign and CustomServer candidates. `catalog_build` joins them to explicit reviewed metadata; its template starts unapproved. The master can host approved custom content with `--content-dir`, `--content-budget-bytes` and an optional public `--content-origin`. The client pages the full catalog and safely reclaims verified cache files as needed. See the [prototype workflow](docs/prototype-1.0.md) for commands and limits. Opt-in `capture_map_metadata` records passive singleplayer observations for review; those records do not approve maps.

For a local operator test, use `./tools/platform-local.ps1 -Start -CatalogPath <approved-catalog.json>`. The launcher builds the operator, probes the configured Steam game-server runtime and writes a loopback client configuration under `dist/platform-local`. Use `-Status` or `-Stop` to inspect or stop only its owned process. Diagnostic draft catalogs are not approved for racing. Launch Neodash through Steam to provide a live client session. Authentication logs contain bounded diagnostic categories, never ticket contents.

`task dev INSTANCES=2` requires PowerShell 7 (`pwsh`). It starts a loopback-only local-dev platform, gives each game process a distinct synthetic identity, writes its loopback URL into the installed `client.json`, and launches the games. This is needed because two windows using one Steam account share one SteamID; the production service correctly treats that as one player and a later login replaces the earlier session. The local-dev platform never accepts these synthetic proofs outside its loopback test setup. Use the native Multiplayer menu. First setup without a running platform or saved settings requires `task dev INSTANCES=2 CATALOG="C:\path\approved-catalog.json"`. An existing compatible platform stays running after the games close; a platform started by this dev session is stopped. `task dev-stop` stops only the service owned by that dev session. Dev config changes are backed up and preserve unrelated settings. The legacy relay is no longer used by this task.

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
cargo test --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
./tools/package.ps1
pwsh -File tests/install_runtime.ps1
cd server
go test ./...
go test -race ./...
go vet ./...
cd ..
git diff --check
```

The Rust tests cover the client core without loading Unreal. The Go suite covers managed lifecycle, admission, control-plane and real worker-process behavior. Neither establishes fresh Rust/Unreal integration. Fake Steam adapters belong only to isolated test fixtures and are never packaged.

For the production Rust client relay smoke test, start the matching Go relay on unused loopback ports:

```powershell
cd server
go build -o ../dist/operator/runwaymp.exe .
cd ..
./dist/operator/runwaymp.exe --role relay --config= --enet-port=17777 --http-address=127.0.0.1:13000
# In another terminal:
cargo run --locked --bin network_smoke -- 17777
```

This tests real ENet interoperability and protocol **v9** using the production Rust client. Use matching client/server builds: v9 adds explicit withdrawal of native readiness and rejects older protocol versions. The managed two-client smoke is part of `verify-prototype`; it simulates native readiness. Neither proves real Steam authentication or a native multiplayer race. Fresh-game acceptance is described in `tests/native_menu_smoke.md`.

## Movement and integration boundaries

- Accepted transforms drive remote ghost cars and native progress/name markers through the existing interpolation path. Cosmetics must already exist locally.
- Movement uses server arrival time, a 75,000 cm/s envelope and a shared 4,250 cm jitter allowance. Elapsed allowance is capped at half a second. Progress changes in either direction share a 0.4 allowance that refills at one track per second; unknown progress does not erase the last known value.
- Well-formed, fresh current-map movement rejections return the accepted pose reliably on channel 0, at most four times per second. Stale and wrong-map reports are ignored. Malformed reports disconnect. Movement remains unreliable; session/lifecycle control is reliable on channel 1.
- Peer traffic has a 480-packet burst / 240 packets-per-second budget and a separate 20-control burst / 5 controls-per-second budget. These are application limits; they do not prevent all transport-level denial of service.
- Managed movement/corrections carry round and spawn generations. A managed spawn must come from server metadata and pass native readiness checks. The developer relay still has an untrusted first-pose baseline and should not be exposed as the public platform.
- Content downloads use HTTPS, bounded sizes, SHA-256 and atomic installation into hash-named mod storage. Verified CSVs are staged into the native levels directory under hash-based names, with separate storage quotas. Native loading must still pass the approved start-anchor checks before readiness.
- Physics, finish detection and supported obstacle behavior remain client-side. Dynamic/procedural tracks, one-life deleter coverage, reconnect behavior and leaderboard isolation need actual multi-instance acceptance tests before release.

Unreal access and ENet updates run on the game thread through a coalesced v3.0.1 BeginPlay/ProcessEvent driver, with actor ticks as a fallback. UE4SS's worker `on_update` must not touch game objects. Retained Unreal objects use weak references or are read from their live owning widget when v3.0.1 cannot resolve a nested weak widget. `ghostCar_C.carRef` points to the local car and must never be treated as a remote actor. The mod preserves the existing checked UE4-specific spawn ABI and world-origin conversion.
