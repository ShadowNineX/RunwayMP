# RunwayMP

Experimental shared driving for **Neodash (Unreal Engine 4.26.2)**. The game keeps local driving physics; a Go/ENet server relays car transforms, and each client renders other drivers using the game's ghost-car mesh. Optional server-controlled car contact is off by default.

## Play

1. Start Neodash with the mod installed. Open the **RunwayMP** tab in the separate **UE4SS Debugging Tools** window (Alt+Tab to it).
   Your display name comes from Neodash's own Steam identity, including the game's saved Steam name when its live lookup is unavailable. The panel identifies cached names; without a usable identity it shows `Player <id>`. Session IDs distinguish players using the same name; names do not grant host permissions.
2. One player chooses **Host locally**. The included server starts in the background and the host joins automatically. The server closes when its host game closes.
3. Friends enter the host PC's IPv4 address and UDP port (default **7777**) and choose **Join server**. `127.0.0.1` / `localhost` connects to your own PC. For LAN/VPN play use the host's address on that network.
4. The session host chooses a level through Neodash's normal menus. Everyone else selects the **Server level** shown in the panel. The server has one active map; clients on another track cannot send or receive gameplay transforms. Reset and pause remain local.
5. **Disconnect** leaves the session. A host can reconnect with **Rejoin my server**, or choose **Stop hosting and disconnect everyone** to close the relay.

Other drivers appear on the native bottom progress bar with their display name and session ID above the marker. Positions follow each player's native progress indicator; leaving the session or losing their updates removes the marker. Labels use three staggered rows, though large groups at the same position can still overlap.

Remote cars also display their Steam name overhead using Neodash's native ghost nameplate. Your own car has no overhead label. Equipped bodies, wheels, colors and animated decals use the game's cosmetic descriptor; wheel spin, steering, suspension, body tilt and boost/hover/drift state travel with the interpolated car pose. Visual assets must already exist on each player's installation; unavailable assets retain the fallback ghost appearance.

If Windows asks about firewall access, the PC owner must handle that prompt. Internet hosting needs a reachable UDP endpoint (port forwarding or a shared VPN). This mod does not provide NAT traversal or a server directory. The local host's HTTP status endpoint is `http://127.0.0.1:3000`; the separate server supports custom ports through its command-line flags.

## Build and install

The existing build uses xmake, MSVC, the checked-out RE-UE4SS SDK, ENet and Go. No Unreal Editor project is needed.

```powershell
task package
# Close Neodash first:
task deploy
task launch INSTANCES=1
```

Without Task, use `./tools/package.ps1` and `./tools/install.ps1`. The installer checks the game directory, refuses to overwrite a running game, and backs up replaced files under `dist/backups/<timestamp>`. It installs the matching built UE4SS runtime, proxy, `Mods/RunwayMP/dlls/main.dll`, and server executable. Existing server configuration is preserved. It sets UE4SS `GraphicsAPI = dx11`, backing up the previous settings: the bundled OpenGL backend crashed when switching between two game instances. Pass `-GraphicsAPI keep` to retain your existing backend.

For a local multiplayer test, close Neodash and run `task dev INSTANCES=2`. This builds, installs, starts a local server, checks readiness, and launches both game instances. Choose **Join server** at `127.0.0.1:7777` in each instance. Keep the terminal open; its server stops when both instances exit. `task dev-stop` stops only the server tracked by this dev session. An existing server on the configured ports is reported as a conflict and is left running. Logs are in `dist/dev`.

The packaged mod is under `dist/Mods/RunwayMP`. Keep its `dlls`, `server`, and `enabled.txt` together. Use the matching UE4SS build; a random release may not expose the same hook/API symbols. Fully restart the game after updates; do not hot-reload DLLs during a race.

## Verification

```powershell
cd server
go test ./...
go test -race ./...
go vet ./...
cd ..
xmake build RunwayMP
xmake build NetworkSmoke
xmake run RemoteMotionTests
```

`NetworkSmoke` exercises the **production C++ client** against a real relay. Start a separate test relay, then run the test:

```powershell
./dist/Mods/RunwayMP/server/runwaymp.exe --config= --enet-port=17777 --http-address=127.0.0.1:13000
# In another terminal:
xmake run NetworkSmoke 17777
```

It checks endpoint validation, two-client identity/roster, transform layout, host-owned map changes, stale map generations, host transfer, all three rule combinations, server clock/bump delivery, guest rule restrictions, disconnect and reconnect. See `HANDOFF.md` for the current live-game evidence and remaining work.

## Server rules

In the RunwayMP panel, the session host can toggle **Deleter enabled** and **Race timer enabled** independently. Both default to enabled. Disable the deleter for free roaming; disabling the timer also hides the native stopwatch. Normal track hazards and falling still apply. Disabling uses the game's native ambience mode, preserving its material updates. Re-enabling the deleter takes effect on each player's next native restart, preventing a mid-run wall jump through the road. Leaving the session while disabled also restores it at the next restart.

Set startup defaults in `Mods/RunwayMP/server/server.cfg`:

```toml
deleter_enabled = false
timer_enabled = false
```

The host can also enable **Car bumps (experimental)**. Eligible remote chassis and wheel meshes use native kinematic physics collision, blocking the local simulated chassis. Wheel-to-wheel contact additionally uses swept spherical approximations of the visible tires and applies a bounded correction to the local chassis, preserving the game's suspension. It is not independently simulated tire physics, and fast impacts can still overlap. The server also detects nearby cars and sends bounded, opposite velocity impulses; clients cannot request an impulse against another player. Wheel corrections and server impulses share a local budget; those limits do not cap native physics contact forces. Contact remains experimental, especially at speed or under latency. Paused, dead, spawning, finished, stale and recently teleported cars are excluded. Guests see rule values as text without checkboxes. Set `car_bumps_enabled = true` in the server configuration or pass `--car-bumps-enabled=true` to enable it at startup.

The standalone server also accepts `--deleter-enabled=false` and `--timer-enabled=false`. Host changes last for the server process; restarting reloads the configured defaults. All players need matching protocol v7 builds. A host transfer retains the active map, level clock and rules.

Runs that disable the deleter/timer, enable car bumps, or use shared obstacle motion are marked as practice. The mod targets the game's leaderboard-submission Blueprint to prevent posting altered times, including after restoring ordinary rules. This protection still needs end-to-end finish verification; the normal finish/results flow is preserved.

## Current scope

| State | Behavior |
| --- | --- |
| Car pose and bar progress | Relayed at about 30 Hz; rendered through a 100 ms interpolation buffer. Teleports snap and missing packets hold the last pose before expiry. |
| Display names, roster, map, rule switches | Shared server state; only the host chooses maps and rules. Host transfer preserves the active map. |
| Pistons, rotors, beam traps and spinning decorators | Their motion phase follows the server's shared level clock, which continues across local restarts. Pistons, rotors and beam traps retain their native attachment/collision updates. Other trap types remain unsupported. |
| Optional car bumps | Native kinematic chassis contact plus bounded server-issued impulses. Server eligibility, client freshness and discontinuity guards gate contact. Local clients simulate their own response. |
| Pause, restart, death, finish, timer values, deleter progression | Local to each player's run. There is no shared race clock or countdown yet. |
| Other track geometry and car physics | The game simulates its local track and car. Other dynamic actor types and random procedural layouts are not yet synchronized. |

- Manual level selection and race starts; no synchronized countdown, shared results or host-directed level travel yet.
- Equipped cosmetics and the native ghost's boost/hover/drift effects are supported. Extra effects absent from the game's ghost actor (such as shield, snow and wheel-friction emitters) and remote death/finish events are not replicated yet. Arbitrary third-party car assets are not downloaded or distributed by the mod.
- No authoritative Unreal physics simulation, passwords, matchmaking, NAT punch-through or comprehensive anti-cheat. The server owns rules, the level clock and bump decisions, but clients still report positions and can modify their own game. Contact sanity checks do not make movement cheat-proof.
- Map matching uses the game's level identifier and a server-issued generation counter. Differently authored custom levels with identical identifiers are not content-verified.
- The controls currently use UE4SS's existing ImGui window. Native Neodash UMG integration remains the target; the old automatically opened confirmation popup has been removed.

## Integration notes

All Unreal access and ENet updates run from `EngineTickPost`; `CppUserModBase::on_update` runs on UE4SS's worker loop and must not touch game objects. ImGui exchanges copied status and queued commands under a mutex.

Use `FWeakObjectPtr` for retained Unreal objects. `ghostCar_C` owns its mesh; **its `carRef` points to the local car and must never be moved or destroyed as a remote visual**. Remote ghosts have their replay tick disabled. Collision is enabled only for eligible car contact; remote physics bodies ignore non-Vehicle channels and query interactions. Local Vehicle response is restored when contact ends. They expire after stale network state; an engine lifespan is refreshed while managed so faults or unloads do not leave permanent ghost actors.

`FinishSpawningActor` requires a **48-byte UE4 transform**, with the return pointer at offset `0x40`. The SDK's generic transform reserves UE5-sized storage and shifts that return pointer; the mod uses a checked UE4-specific parameter struct instead.
