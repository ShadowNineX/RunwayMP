# 1.0 prototype milestone

Goal: two players can complete managed multiplayer races across all default
campaign maps and online maps provided by the configured CustomServer, return
to the lobby and race again without restarting Neodash.
This milestone does not change the existing package version or claim a release.

## Acceptance gates

| Gate | Required evidence | Current status |
| --- | --- | --- |
| Campaign coverage | Enumerate every default campaign map with its real native ID/content; exercise native loading across the catalog | Inventory tool finds 73 installed campaign candidates; native metadata/loading verification pending |
| CustomServer online maps | Integrate the actual server listing/download contract, preserve content identity across clients, support refresh and native CSV loading | Inventory, catalog publication, immutable hosting and paged picker implemented; reviewed native metadata and game verification pending |
| Build and regression checks | Rust tests/lint; Go tests/race/vet; pinned native DLL build; installer preservation | Run `tools/verify-prototype.ps1 -Native` and retain its report |
| Room lifecycle | Two game clients authenticate, create/join one room, agree on map/rules and show both players | Two native Rust clients passed create/public discovery/join, shared map/Retry rules, 2/8 membership and leave reconciliation on 2026-10-28 using loopback development identities; production Steam flow remains to qualify |
| Verified native travel | Both clients load the approved CSV/revision, verify the real start anchor, then become ready | Fresh game run and reviewed catalog required |
| Synchronized race | Server grants the current round/spawn; countdown releases input once; cars, names and progress remain visible | Fresh two-client game run required |
| Finish and replay | Finish produces one result per player; returning to lobby allows a second race | Fresh two-race game run required |
| Recovery | Retry/death obey mode; disconnect, worker replacement and rejoin cannot reuse stale round/spawn authority | Automated regressions plus fresh game run required |
| Native lifetime | Travel/world replacement, pause/menu interaction and leaving restore input/collision; no stale UObject faults | Main menu, Settings and campaign 1-01 load/reset/pause/return passed with rebuilt menu handles; race collision and broader travel coverage remain |
| Runtime ownership | Package/install preserve separately installed official UE4SS v3.0.1, proxy and existing configuration | Installer fixture plus package inspection |

The goal stays open until the required native evidence exists. Offline FFI
stubs, a successful DLL link and a legacy relay smoke do not prove these gates.
In particular, a test-supplied readiness flag is not proof of native travel.

## Repeatable automated checks

```powershell
pwsh -NoProfile -File tools/verify-prototype.ps1 -Offline -Native
```

The script stops on the first failed command, writes a structured report to
`build/prototype/verification.json`, and never launches or deploys to Neodash.
`-Offline` applies to Cargo tests/lint; native SDK preparation still needs its
pinned cached artifacts or network access. Omit `-Native` for core checks only.
The report always leaves native game verification false.

The managed interoperability check uses two production Rust NetworkManagers,
the real Go platform signer, worker bootstrap and master admission confirmation.
It covers countdown, grants, clock sync, correction, finish/results and signed
reconnect. Its fixture supplies native content/anchor/finish readiness; it does
not prove real map loading, Steam authentication or Unreal physics. Fixture
authentication lives only in Go test sources and is not part of the operator.
Protocol v9 withdraws native readiness reliably: staging grants are invalidated
on withdrawal, and a racer that loses readiness waits for the next round.
Deploy matching client and server builds; older protocol versions are rejected.

## Map source inventory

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

The origin above is an operator placeholder. The Go master can serve verified,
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

`tests/catalog_pipeline.ps1` exercises the real Rust compiler, Go content route,
managed room manifest and local launcher reuse with synthetic bounds. It also
checks that stopping the master releases its child worker's UDP port. It uses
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

The prototype targets two players and both requested map sources. Catalog
entries must reflect actual content; do not silently omit a campaign map or
label an online map playable based only on its successful download. Keep the
CustomServer implementation outside this repository and integrate its API.
Public hosting, ranked integrity and large-player performance qualification
remain outside this milestone.

## Remaining qualification work

1. Join the campaign/online candidate inventories to reviewed native start,
   rotation and finish metadata. Candidates are not approved catalog entries.
2. Verify the native loader and passive observer in Neodash for both map sources,
   then exercise the reviewed catalog across all default campaign maps and the
   online inventory. No live online inventory was bulk-downloaded during tests.
3. Complete the fresh two-game acceptance gates above, including two successive
   races, staging cancellation, a live readiness loss, leave/rejoin and map travel.

The goal remains active until those gates are backed by evidence. The current
automated verification report and inventory files are local build artifacts,
not a release or a claim that every map is playable.
