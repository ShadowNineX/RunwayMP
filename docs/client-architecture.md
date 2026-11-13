# Rust client layout

`runtime.rs` owns the client managers and dispatches their Unreal work on the
game thread. `rust-server/` builds the separate master and relay without depending on the mod.

| Area | Implementation | Responsibility |
| --- | --- | --- |
| Runtime | `runtime.rs`, `lib.rs` | UE4SS entry points, lifecycle and reentrant event policy |
| Engine access | `unreal.rs` | Typed Rust access to opaque weak Unreal handles |
| Protocol | `protocol/` workspace crate | Shared protocol v10 types, little-endian codecs and packet validation |
| Networking | `network/` | ENet, admission, replication, interpolation and contact validation |
| Services | `services/` | HTTP worker, Steam session identity and verified content storage |
| Menus | `ui/` | Lobby coordination, native UMG rendering and input |
| Gameplay | `game/` | Native travel, race rules, remote vehicles, HUD and physics |
| Operator helper | `bin/steam_auth_helper.rs` | Steam game-server ticket validation |
| Interoperability tests | `tests/smoke/` | Production client relay and managed-match checks |

Keep UObject access on the game thread. `bridge/` exposes checked UE4SS v3.0.1
capabilities through a C ABI; gameplay and menu policy stay in Rust. Handles
refer to weak objects and may become invalid during travel or garbage collection.
HTTP and content workers only exchange copied data with the game thread.

[`ue-types`](https://docs.rs/ue-types/latest/ue_types/) covers Unreal value types and [`unreal_asset`](https://docs.rs/unreal_asset/latest/unreal_asset/) can inspect cooked assets offline. Neither exposes live UObject reflection or the pinned UE4SS ABI. The client uses the game's native PNG thumbnail loader. If the handwritten ABI declarations become hard to maintain, generate them from `bridge/runwaymp_bridge.h` with [`bindgen`](https://rust-lang.github.io/rust-bindgen/) and keep the checked Rust API above them.

Test implementations and fixtures live under `tests/`. Private unit tests use
conditional external module declarations in the matching source modules; the
test bodies and helpers remain outside `src/`. See `tests/README.md` for layout
and commands.

Remote vehicles render from a 100 ms snapshot buffer on every game update.
Position, shortest-arc rotation, wheel/body animation and HUD progress share
that history. Packet loss holds the newest pose; a teleport, long gap, map,
round or spawn-generation change clears history instead of blending across a
discontinuity. Actual Unreal rendering still needs native-game verification.

Cargo owns the client build. The default features support offline tests;
`tools/build.ps1` enables the native `ue4ss` feature and prepares the exact
release import library and pinned third-party SDK headers. The runtime DLL and
proxy are installed separately by the user. Fresh Rust client game acceptance
is still required; see `tests/native_menu_smoke.md`.
