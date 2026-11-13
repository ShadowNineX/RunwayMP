# 1.0 prototype milestone

The first prototype targets two Neodash clients on one PC, one loopback
master and the built-in campaign. The master starts its managed race worker
automatically. Custom maps are deferred until built-in racing and syncing work.
This milestone does not change the existing package version or claim a release.

## Acceptance gates

| Gate | Required evidence | Current status |
| --- | --- | --- |
| Campaign coverage | Every track in the cooked campaign selector is available by default; test native loading | Both Neodash clients loaded and spawned on all 73 tracks, with 146 valid receipts |
| Map selection and voting | Owner can select a track; both clients receive the same server ballot and load its winner | Both clients replayed S-04 after a Replay vote, and loaded 1-04 after voting to move on from 2-13s |
| Escape during racing | Escape menu remains interactive without freezing the shared race | In native Retry on 1-01, the stock menu remained open while the Deleter caught the car and its next spawn was applied |
| Build and regression checks | Rust workspace tests/lint; Rust operator smoke; pinned native DLL build; installer preservation | `tools/verify-prototype.ps1 -Offline -Native` passed on 2026-11-13 |
| Room lifecycle | Two game clients authenticate, create/join one room, agree on map/rules and show both players | Two native Rust clients passed create/public discovery/join, shared map/Retry rules, 2/8 membership and leave reconciliation on 2026-10-28 using loopback development identities; production Steam flow remains to qualify |
| Verified native travel | Both clients load the server-selected CSV/revision, verify the live start marker, then become ready | All 73 native map pairs passed. Also verified a live join and a same-room replay on S-04 |
| Synchronized race | Server grants the current round/spawn; countdown releases input once; cars, names and progress remain visible | While driving 1-01, both clients logged 30 visible remote-car frames at positions between moving snapshots |
| Finish and replay | Finish produces one result per player; returning to lobby allows a second race | The worker accepted the host's physical finish on 2-13s once. Both clients saw the ballot and started a second race on the winning track, 1-04 |
| Recovery | Retry/death obey mode; disconnect, worker replacement and rejoin cannot reuse stale round/spawn authority | Both clients received fresh Retry spawns after pressing R. An eliminated One Life guest used both camera modes, then left and rejoined the live race as a spectator without receiving a spawn |
| Native lifetime | Travel/world replacement, pause/menu interaction and leaving restore input/collision; no stale UObject faults | Main menu, Settings and campaign 1-01 load/reset/pause/return passed with rebuilt menu handles; race collision and broader travel coverage remain |
| Runtime ownership | Package/install preserve separately installed official UE4SS v3.0.1, proxy and existing configuration | Package build and installer preservation fixture passed on 2026-11-13 |

Offline FFI stubs, a successful DLL link and a legacy relay smoke do not
prove these gates.
In particular, a test-supplied readiness flag is not proof of native travel.

## Two clients on one PC

With the official UE4SS v3.0.1 runtime installed and Neodash closed, run
`task dev INSTANCES=2`. It packages and installs the client, launches one
loopback master and opens two Neodash windows. The default catalog is built
from the installed campaign files, so no catalog path or download is needed.
The master and its managed workers listen only on loopback in this mode.

In the first window, open Multiplayer and create a lobby. Pick a map from the
six-tile pages with the game's installed thumbnails. In the second window, enter the lobby code, or make the lobby
public and join it from the browser. In One Life, both players click Ready.
In Retry, both players can join and the owner can start without Ready clicks.
Use Escape during the race to check that the menu opens and the
other player's simulation still advances. At Results, both players see the
same server ballot; vote and verify both clients load the winning map.

The FModel campaign widget `WIDGET_campaign2` supplies the 73 real track IDs,
display names and grid coordinates in `config/campaign-identities.json`.
Loose CSVs outside that selector include menu scenes, old maps and user/test
files and are not imported as campaign tracks. The game exposes
`mapSaverAndLoader_C.loadLevelFromIndexOrName(index, levelName, levelId)`;
the client passes the chosen native name and its cooked `levelID`, then waits
for the native level and current-world start actor. Each client checks its
installed CSV against the server's SHA-256 before travel. Neodash's
`startLine_C.calculateSpawnLocation` gives the actual car spawn, which can be
above the CSV's start actor. The server still authorizes the round and spawn.
For a second race, the client returns to Neodash's main menu to invoke the
same campaign loader again. The multiplayer room stays connected across that
world change.

The loopback catalog uses real CSV markers and deliberately coarse finish
envelopes for local testing. The native finish event must still fire. These
entries are rejected by the public catalog validator. Public hosting still
requires reviewed native geometry and an explicitly supplied approved catalog.

## Repeatable automated checks

```powershell
pwsh -NoProfile -File tools/verify-prototype.ps1 -Offline -Native
```

The script stops on the first failed command, writes a structured report to
`build/prototype/verification.json`, and never launches or deploys to Neodash.
`-Offline` applies to Cargo tests and lint. Native SDK preparation still needs
its pinned cached artifacts or network access. `-Native` also runs the campaign
receipt fixtures, which require PowerShell 7.4 or newer.
The report always leaves native game verification false.

The managed interoperability check uses two production Rust NetworkManagers,
the real Rust master signer, worker bootstrap and admission confirmation.
It covers countdown, grants, clock sync, correction, finish/results, signed
reconnect and a vote that rotates both clients into the next race. Its fixture
supplies native content, anchor and finish readiness. It does
not prove real map loading, Steam authentication or Unreal physics. The fixture
uses the operator's explicit loopback-only development authentication.
Protocol v12 carries the assigned starting slot and the shared race time of
each spawn grant. Deploy matching client and server builds.

The prototype runs one race per map. The host can start Retry once a racer
connects. A crash automatically returns that racer to their assigned start
with a fresh personal Deleter. R also requests a reset. In One Life, racers
ready up before the match and can spectate after elimination.
Leaving during the race forfeits an unfinished life and reconnecting restores
the server's round state. Neodash's stopwatch is synchronized to the worker's
race start and is shown in the official build. Each Deleter can affect only
its owning racer. After Retry, it starts a fresh chase from that racer's
server-authorized spawn time while the stopwatch continues running. Voting opens for 30 seconds
once the race ends. The ballot offers up to six shuffled alternatives and a
separate vote to replay the current map. An empty ballot advances to a
different map when one is available.

## Map source inventory

For a native campaign coverage session, install the development client and
use PowerShell 7.4 or newer. Choose a new run ID each time and use that ID and
directory in both PowerShell windows. Continue past Neodash's startup screen
in both clients. The controller then opens a Retry room per map and waits for
the two clients' native spawn receipts.

```powershell
$run = 'campaign-01'
$runDirectory = Join-Path $PWD "build/native-campaign/$run"
$catalog = 'dist/dev/local-campaign-catalog.json'
pwsh -NoProfile -File tools/dev.ps1 -Instances 2 -CatalogPath $catalog `
  -CampaignRunId $run -CampaignRunDirectory $runDirectory
```

```powershell
$run = 'campaign-01'
$runDirectory = Join-Path $PWD "build/native-campaign/$run"
pwsh -NoProfile -File tools/run-native-campaign.ps1 -RunId $run -RunDirectory $runDirectory
```

Each client writes its own receipt log in the run directory once the race
starts and the other player's car exists in the game world. The race checks
below cover finishing, Retry, One Life, Escape, and visual interpolation.

```powershell
cargo run --locked --bin catalog_inventory -- campaign `
  'C:\Programs\FModel\Output\Exports\Runway\Content\mainMenu\campaign\WIDGET_campaign2.json' `
  'G:\SteamLibrary\steamapps\common\Neodash\Runway\Content\external\levels'
```

The command reads the cooked campaign buttons and hashes their installed CSVs;
it does not modify the game or approve maps. The observed current export has
73 campaign IDs. The CLI requires that count by default (an explicit positive
final argument selects a different reviewed export count), checks composite
campaign coordinates, and rejects missing or unsafe native IDs. The checked
inventory is retained locally at `build/prototype/campaign-inventory.json`.
Inventory records still require independently checked native
start/finish metadata before admission to the managed playable catalog.

The installed `Mods/CustomServer/Scripts/main.lua` redirects onlineManager to
`https://neodash-api.qubiplex.com/`. The local `C:\Coding\neodashapi` checkout
was pulled with `--ff-only`; its tracking branch `refactor/hono-api-tests` was
already current at `bc08294b6b074911aa0834e7966165508db1611c` on 2026-10-28.
Its `src/routes/public.ts` and `src/handlers/public/levels.ts` define
`POST /requestLevelList`, `/requestLevelListInformation` and `/requestLevel`.
The multiplayer adapter must consume that actual contract and immutable CSV
content, rather than treating the native online menu as an approved catalog.

```powershell
cargo run --locked --bin online_inventory -- `
  'https://neodash-api.qubiplex.com/' --cache-dir 'build/prototype/online-content'
```

This operator command pages the public listing, retrieves map bytes and emits
hashes/source identities with `approval_required=true`. It optionally writes
content under hash filenames in the explicitly supplied cache. Requests use
the backend's native form contract; response delimiters and base64 punctuation
are preserved. It rejects redirects, non-HTTPS public URLs, repeated IDs and
oversized responses. The default aggregate transfer budget is 1 GiB; an
explicit positive `--max-total-bytes` overrides it. At most 512 pages are read;
exhausting a budget fails rather than emitting a silently partial inventory.
Downloads can increment the custom server's normal download counters. The
automated checks use isolated HTTP fixtures, not bulk downloads from this API.
These records are candidates for the approved playable catalog. Publication
requires reviewed native bounds; downloading a map does not approve it.

## Catalog publication and content hosting

Generate an unapproved metadata worksheet from both inventories:

```powershell
cargo run --locked --bin catalog_build -- metadata-template `
  --campaign build/prototype/campaign-inventory.json `
  --online build/prototype/online-inventory.json > build/prototype/map-approvals.json
```

Every candidate must have explicit approval, matching content hash, evidence,
supported modes, start position/rotation and finish bounds. The compiler rejects
missing or malformed metadata rather than silently publishing a partial catalog.
After reviewing those fields, publish the catalog:

```powershell
cargo run --locked --bin catalog_build -- `
  --campaign build/prototype/campaign-inventory.json `
  --online build/prototype/online-inventory.json `
  --approvals build/prototype/map-approvals.json `
  --content-base-url https://maps.example.com > build/prototype/catalog.json
```

The origin above is an operator placeholder. The Rust master can serve verified,
approved online bytes at `/v1/content/<sha256>` using `--content-dir` and
`--content-budget-bytes` (default 1 GiB). Cache filenames are plain lowercase
SHA-256 values. Bytes are checked and frozen at startup; unknown hashes are not
served. Set `--content-origin` to the public root origin when the master owns
that route behind a proxy. External content hosts remain supported.

For isolated local development, the compiler's `--allow-loopback-http` and the
master's `--local-dev-auth` permit literal loopback HTTP. Public content requires
HTTPS. `tools/platform-local.ps1 -Start` and `tools/dev.ps1` accept
`-ContentDirectory` and `-ContentBudgetBytes`; `task dev` accepts `CONTENT`.
The catalog picker loads complete, consistent snapshots in bounded pages, with
an explicit 8192-entry limit. It does not truncate to 512 maps. The client cache
reclaims only verified mod-owned content, protects the current native map and
preserves edited or unrelated files.

`tests/catalog_pipeline.ps1` exercises the real catalog compiler, Rust content route,
managed room manifest and local launcher reuse with synthetic bounds. It also
checks that stopping the master releases its room worker's UDP port. It uses
temporary game-directory fixtures and supplies no native qualification.

## Passive native metadata capture

Set `capture_map_metadata` to `true` in the installed RunwayMP `client.json`,
then fully restart Neodash. Play maps normally in singleplayer. The observer
samples the start anchor and finish component bounds on the game thread and
writes copied observations beneath `Mods/RunwayMP/observations`. Hashing and
journal writes run on a bounded background worker. Capture is off by default.

Records remain unapproved. Component bounds must be checked against actual
finish behavior, and the installed CSV hash alone does not prove the bytes
loaded by Unreal. Review the observations before entering approval metadata.

The existing production-client legacy relay smoke is documented in the README.
Use `tests/native_menu_smoke.md` for the detailed game checks. Do not hot-reload
the DLL; install with the game closed and restart after a client update.

## Native evidence to retain

For each game run record the package DLL SHA-256, Neodash/UE4SS versions, catalog
revision/hash, mode, player count, start/end times, exact steps, results and
relevant redacted client/worker logs. Exercise two consecutive races, a retry,
a leave/rejoin and a map transition. Record failures as failures; no invented
coordinates, placeholder approved catalog or historical C++ qualification.

The first prototype targets two players on the built-in campaign. CustomServer
integration, public hosting, ranked integrity and large-player performance
qualification remain outside this test pass.

## Remaining qualification work

1. Verify two clients reach the selected built-in track and complete a race.
2. Verify remote motion during racing and with Escape open, then vote and
   complete a second race on the winning map.
3. Exercise the remaining campaign maps, staging cancellation, readiness
   loss and leave/rejoin. Qualify custom maps separately after that.

The automated verification report and inventory files are local build
artifacts. They do not establish that every map is playable in multiplayer.
