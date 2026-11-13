# Native multiplayer menu regression checks

## All 73 campaign maps (2026-11-13)

With development DLL `23E0C2A2C68E` and UE4SS 3.0.1, the same two Neodash
processes started on all 73 built-in tracks. Each verified its map revision
and native start, applied the server spawn, entered Racing, and detected the
other car's visible mesh. The campaign run `native-20261113-052334` recorded
146 valid spawn receipts. The controller completed all maps. The report reader
initially failed because Windows required a shared open on the live logs.
After that fix the validator accepted the original receipts with no errors.

This run covers repeated track loading and car presence. It did not drive to
each finish or measure how smoothly a moving remote car appeared.

## Late join and native replay (2026-11-13)

On development DLL `754A3B10531F`, one client started S-04 (`space1-05`)
before the other entered the room code. The guest loaded the same track and
applied its first spawn about 21 seconds into the race. Both clients created
the other player's car. R gave both a second spawn; the host had fallen off
the track before resetting. After the timer expired, both saw the same six
voting thumbnails and the host's Replay vote. Both returned to the two-player
lobby with S-04 selected, and starting again applied fresh spawns to both in
the new map epoch. This run did not test crossing the finish line.

On 1-01 in the same build, the stock Escape menu stayed visible while the
world resumed and the Deleter forced another spawn. Clicking its Main Menu
action exposed a stale multiplayer session and respawn HUD after travel.
On installed development DLL `F543BB9A9109`, Escape > Main Menu left the
session and removed the stale HUD. Stock Settings and Multiplayer both
accepted mouse clicks after travel. Reopening Multiplayer showed its browser,
and the code for the now-empty room returned “room not found.”

## Native interpolation and One Life reconnect (2026-11-13)

On development DLL `492C0C4F6F95`, both clients loaded 1-01 in One Life.
The motion probe recorded 30 frames per window where the visible remote
actor's actual position matched the sampled position between two moving
snapshots. A native trap death eliminated the guest. The host received the
crash, and the guest saw only the live car and switched between Player view
and Free look. R did not respawn the guest, and Escape kept the stock menu
open while the race continued. In a second race, the eliminated guest used
Escape > Main Menu, then joined the running room again. The same client
loaded 1-01, acquired the live racer’s camera, and received no new spawn.
Receipts and logs are in `build/native-campaign/native-race-20261113-b`.

## Native finish and next-map vote (2026-11-13)

The first physical finish attempt opened Neodash's single-player completion
screen, displayed world rank 1, and wrote the regular profile's progress save.
The multiplayer worker received no finish, and external submission could not
be confirmed. Subsequent finish runs used a separate Unreal user directory for
each client and disabled Steam integration for those clients.

On development DLL `F0C87382EE2C`, both clients loaded 2-13s (`level2-05s`).
The development fixture gave the host one native physics impulse before the
stock finish portal. Crossing it invoked the native finish function, and the
worker accepted one result for the current player and spawn generation. The
host saw Finished, and neither isolated progress save changed. Both clients
received the ballot, voted for 1-04, and applied fresh spawns on that track
(`demoMap3`) in the next map epoch. Logs are in
`build/native-campaign/native-finish-20261113-d`.

The installed development DLL `AA7D3CA54BB1` repeated the physical finish and
worker acceptance. Both isolated progress saves matched their pre-finish
hashes, and the regular profile matched its hash after the first test. Logs
are in `build/native-campaign/native-finish-20261113-f`.

## Protocol v12 Retry verification (2026-11-13)

The `19A2F6F2ED28` development DLL was installed against the local v12
master. Both Neodash clients loaded 1-01 and saw each other's car. With the
Deleter enabled, both clients received and applied replacement spawn grants
while idling at the start. Pressing R in each window also produced a new
spawn. Each replacement reset the Deleter schedule from the worker's grant
time, and both clients recreated the remote car after its crash. Later
Deleter deaths were approximately six seconds apart for the idle cars.
The native Escape menu remained open through a further crash and respawn,
and Resume returned to the live track.

## Lobby layout and map rotation checks (2026-11-13)

Neodash's exported `DefaultEngine.ini` uses the shortest viewport side for
UMG DPI scaling. The campaign menu groups controls in safe-zone ScaleBoxes,
and the level preview uses a fixed SizeBox inside a ScaleBox. The multiplayer
panel fits into the live DPI-adjusted viewport and keeps the 3×2 grid and
pagination above its persistent footer.

The installed development DLL (`4AEF77917184`) showed all six thumbnails,
the single-line page count and the full lobby status at 640×360 and after
maximizing the same window. Next advanced the page and restoring the small
window kept that page visible. The two-player roster fit at 640×360, the host
saw the guest become Ready, and only the host saw Start match.

In the One Life retest, one of three racers disconnected and the two
remaining racers reached Results. Both recorded the H-04 vote, returned to
a 2/8 lobby, readied and started the next race. Both loaded H-04, but the
spawn grant timed out. This run verifies the lobby cleanup and map rotation.
The following build waits for Neodash's native reset handoff before reporting
Ready. With that build, both Retry clients loaded H-04 from the main menu
and showed the other car on the starting grid. Both reached Results with
six voting previews and received the two Replay votes. Starting the replay
timed out on both clients because the native pawn remained dead. A separate
trial using Neodash's `replayLevel` event produced a repeated death loop
with the Deleter enabled and was reverted. Retry after death and reliable
second-round spawning remain open.

## Spectator camera verification (2026-11-13)

Three Neodash clients loaded 1-01 in One Life using UE4SS 3.0.1 and the
local v11 Rust server. The development crash action eliminated player 2.
Both live clients logged that crash, and player 2 saw player 1 from above
and behind the car. R switched the camera from player 1 to player 3. F
entered Free look, mouse movement orbited the car, and F restored Player
view. Escape kept the native menu open while the spectated race continued.
After player 3 disconnected, the camera automatically returned to player 1.
The spectator and host both reached Results, saw the replay vote, and
returned to the lobby. The disconnected slot remained in Connecting state
and blocked a new start in that lobby, so a second spawn was not verified.

The managed smoke also asserted that the eliminated client receives the
exact camera sample sent by a live racer. Camera interpolation tests cover
origin changes, FOV, yaw wrapping, camera cuts and spawn boundaries. The
native run used mouse and keyboard.

## Two-client race verification (2026-11-13)

With the pinned UE4SS 3.0.1 runtime and a local protocol v10 master, the lobby
listed 73 campaign maps. The host started 1-01 in both windows. R returned a
racer that had moved down the track to the starting area. Escape kept the
native menu open, and the car was farther down the track on Resume. A second
client also joined a running race and loaded 1-01 from the main menu.

A later development DLL created a remote car in both clients. The host saw
the other car alongside its own before and during Retry. The One Life test
blocked R before elimination, and both clients logged playing a received
remote crash. Both racers were eliminated close together, so this run did
not verify a lasting spectator camera or switching between live racers.

The two clients joined with a randomly generated lobby code entered in
lowercase. Results showed six campaign thumbnails and the Replay control.
One client voted to replay and the other received the vote count. The local
ENet/HTTP fixture separately verifies One Life reconnect and crash authority,
mid-race admission, and clock agreement across Retry.

The compact roster was checked in both 640×360 windows. Both player rows
were visible above the race controls, and the host saw the guest's Ready
change while remaining Not ready. The guest had no Start match control.

## Rust client verification (2026-10-28)

Computer Use exercised the installed Rust client against the user's official
UE4SS v3.0.1 (`d935b5b`) runtime. The runtime, proxy, UE4SS settings and existing
client configuration were hashed before and after installation and preserved.
All 99 UE4SS symbols imported by the tested client exist in the installed DLL.

The missing main-menu entry was reproduced and traced to two bridge defects:
case-sensitive string property lookup disagreed with Unreal FName identity, and
the pinned SDK rejects live weak objects whose native serial is still zero.
The checked bridge now uses FName matching and a deletion-listener-backed
generation identity for those objects. Main-menu discovery and injection were
observed succeeding in the real game.

Verified with the Rust renderer:

- All eight main-menu entries fit at 640x360. Multiplayer opens on one click;
  Back restores the stock menu; native Settings still opens and closes.
- Loading campaign 1-01, resetting, pausing and returning to the main menu
  reconstructs one Multiplayer entry without accumulating a layout offset.
- The Impeccable layout pass preserves the cooked cyan banner brush and Jura
  font, gives action buttons consistent dimensions, wraps information text,
  keeps section headings separate, and leaves Back/Leave outside the scrollers.
  Browser and lobby were checked at 640x360 and a maximized desktop window.
- Two fresh game clients authenticated with local development identities.
  Client one created a lobby and made it public; client two found it and joined.
  Both showed 2/8 players, the same map and Retry rules. Enter toggled Ready.
  Leaving on client two restored its browser and updated the host to 1/8.

Native testing also found incorrect explicit keyboard-navigation parameter
names and dispatch of disabled actions. Disabled delegate dispatch is now
revoked and was checked in-game; the final build applies navigation links only
after viewport construction and removes duplicate outer-widget focus stops.
The final installed build passed native keyboard confirmation after the user
dismissed a Windows Security firewall prompt. Down skipped disabled Start;
Enter changed Retry to One Life; Tab and Enter restored Retry. Ready/Unready
changed the available focus targets, and three Down presses from Ready with
Start disabled reached Leave; Enter returned to the browser. Clicking disabled
Start did not dispatch. No security dialog was automated.

A fresh browser also passed without the previous false pending-request error.
Held-request regressions cover the slower case where a periodic poll expires
while directory/me requests are queued or active. Background reads retain
their scheduled deadline; mutation responses still reconcile immediately.

This is menu and room-lifecycle evidence, not completed race acceptance.
The local diagnostic map still lacks reviewed playable metadata. No two-client
native race, finish/replay, physical controller test, or all-map qualification
has passed. The native cooked font also lacks some decorative Steam-name
glyphs. The smaller-window checks cover the game's 16:9 DPI layout; extremely
narrow windows still scale the panel rather than switch to a stacked layout.

Local evidence is retained in `build/prototype/native-before-ui-polish.log`,
`native-ui-two-clients.log`, `menu-startup-abi.json`, and
`impeccable-installation.json`. `native-menu-verification.json` records each
tested DLL and the passed final keyboard confirmation; the corresponding
native log is `native-ui-final-keyboard.log`.
The automated report retains a bare Go compiler failure and its successful
catalog retry; the later native checks also passed.
The historical sections below describe the
C++ predecessor and must not be used as Rust race qualification.

## Panel replacement (2026-09-13)

The banner-only overlay has been replaced by a single native UMG panel. The
main-menu Multiplayer entry still uses Neodash's banner; inside Multiplayer,
headings, room details, server/map descriptions and status are real TextBlocks.
Only actions are buttons. The code field is an EditableTextBox. Action and
details columns scroll independently; Back/Leave stays outside the scrollers.

Check the current panel rather than the historical banner paging below:

- Open Multiplayer on the first click; authenticate and restore existing room
  membership. Headings and status must not take keyboard focus or look clickable.
- Click the upper, middle and lower parts of Ready, Mode, Leave and Create lobby.
  Each must trigger its own action exactly once. Try Enter on a focused action.
- Leave a lobby, focus the code field, type a code, refresh and ensure it remains.
  Invalid-code failure must be readable and Back must still work.
- Show three rooms and long names, scroll the details column and reach both
  code-join buttons. Action paging must not replace the persistent room controls.
- Change Browser/Lobby/Results screens from a later list page: reset page to one.
- In the lobby map picker, Random map must choose a different approved map and
  leave the room name, privacy and mode intact. With no alternative, disable it
  and explain the single-map catalog. Test multiple revisions/duplicate IDs:
  the same underlying map must not be selected again or gain extra weight.
- Hold a mouse button on an action during a service refresh; rebuilding must
  wait for release. One click must not activate the newly focused first action.
- Resize to a short window: the shared ScaleBox must keep footer actions visible
  and align clicks with the scaled controls. Return to the native menu and verify
  Settings still works.

`cargo test --locked ui::text::tests` covers Unicode truncation, malformed UTF-8 and
line-separator normalization. It does not prove font glyph coverage or rendering.

Run against the packaged mod and its matching UE4SS DLL in Neodash. Close the
game before using `tools/install.ps1`; do not hot-reload the mod. UObject
cleanup from a mod destructor is not safe, and live unload is unsupported.

## Startup and input

1. Start a fresh game and reach the main menu. All eight entries, including
   MULTIPLAYER, must fit on screen.
2. Inspect UE4SS.log. There must be no integration panic, bridge fault, or
   `ProcessEvent ... function is unavailable` failure. The Rust renderer uses
   the existing cooked button delegate; the predecessor's custom handler and
   startup log messages are not emitted by this client.
3. Click MULTIPLAYER. The MP menu must open on the first click.
   The normal logo/menu must be hidden.
4. With enough maps or rooms for paging, click Next page, then activate Previous
   page with Enter. Each activation must change one page. Headings, details and
   status are plain text in the panel; only actions are buttons. Clicks must
   select only the intended action. Disabled actions and informational labels
   must not activate or steal keyboard focus. Scroll columns retain access to
   overflowing content, and the footer stays inside the viewport.
5. Click BACK. Native menu controls must be restored. Enter on the focused
   Multiplayer button must reopen page one. Repeat the open/back cycle.
6. Open native SETTINGS after leaving Multiplayer. It must still work normally.

## Configuration and authenticated states

- With an empty `master_url`, opening MP must show the missing-service error.
  BACK and paging remain usable; service-dependent actions stay disabled.
- With an operator-configured service, authentication completion must enable
  available actions without reopening the menu. Busy actions must disable and
  re-enable after their response.
- Type a code, change pages and return: preserve the text. Tab/arrow focus
  belongs to the editable box, never a decorative wrapper.
- Party/room membership and ownership changes must refresh the visible rows.
- On Lobby -> Racing, restore gameplay input even if the race menu was never
  opened. Opening/closing the race menu must transfer focus appropriately.

## Map picker

- With multiple configured maps, the owner can select a map, see its selected
  state and choose Random map to select a different map. Pagination must retain
  the current selection. Map changes use the existing server settings endpoint.
- With one map, Random map is disabled and explains why. With no catalog, show
  an empty state. Nonowners cannot change the selected map; controls are also
  disabled while a request is pending or the room is no longer editable.
- Use real approved catalog entries for gameplay checks. Diagnostic zero
  spawn/finish coordinates do not establish playable content or racing readiness.

## 2026-09-13 panel verification

The panel/map-picker build was installed and rendered in a fresh game at
1920x1022. Steam authentication restored the private lobby. Single mouse clicks
changed Unready to Ready (disabling Start), changed One life to Retry without
changing readiness, left the lobby, and returned to the native main menu.
The code field accepted keyboard selection and direct key entry; submitting
an invalid code displayed `Error: room not found`. The computer-use type_text
operation did not insert text, so bulk paste was not verified.
The one-map catalog showed the selected map and disabled Random explanation.
Multi-map selection, controller hardware and full races remain unverified.
The final follow-up clears stale room status when leaving/losing a lobby.

## 2026-09-12 verification boundary

The original installed log proved click-hook registration occurred before
ProcessEvent address discovery and failed permanently. Fresh-game checks after
the repair verified mouse opening, keyboard reopening, next/previous paging,
Back, repeated opening, native Settings, and the unconfigured-service state.
Packaging, PlatformClientTests, and diff whitespace checks passed.

The spacing follow-up reduced row spacing from 100 to 64 layout units while
preserving native banner size and input behavior. Fresh-game checks verified
both compact pages, mouse Next Page, keyboard Previous Page, and mouse Back.

The installed service URL was empty. Authenticated room/party operations,
code submission, controller hardware, and live race transitions require a
configured service and were not exercised in this check.

Later in the same session, a local master was configured and the Steam client
ticket callback completed. The real helper initially rejected it with
`ticket_begin_4`. The installed Steam manifest and official store listing
confirmed Neodash's AppID is **1514950**, correcting the repository's wrong
1585250 value. The corrected helper accepted a real 234-byte ticket with
callback result 1, and in-game authentication enabled the lobby controls.
Create Custom Match produced a private 1/8-player room with a join code; the
worker log confirmed the game connected from loopback. This does not verify
a second player, synchronized racing or native travel.
The latest package includes the native loader ordering, bounded load timeout,
cursor/focus restoration and explicit content retry changes.

Live testing also found partial banner hit areas: Create Custom Match and
Previous Page responded around the lower middle of the visible banner but
missed higher clicks. At the 1920x1022 capture, the Previous Page banner at
x450 responded at y274 but not y253. Next Page responded at x450,y380.
Refine this without enlarging the row gaps or making decorative parents
intercept other rows, and verify mouse plus keyboard activation afterward.

Windows opened a firewall prompt for the local worker executable after room
creation. The user was away and computer-use cannot operate security dialogs,
so live checks paused there. The running catalog is explicitly a diagnostic
draft: its zero start/finish coordinates are not approved for racing.

## Rust prototype qualification checklist (2026-10-28)

The historical C++ checks above do not qualify the Rust package. Record its
DLL hash and use the matching protocol v10 master and worker builds.

1. With the game closed, install the packaged RunwayMP client. Preserve the
   separately installed official UE4SS v3.0.1 runtime and proxy.
2. For metadata collection, enable `capture_map_metadata` in `client.json` and
   fully restart. Play campaign and downloaded online maps in singleplayer.
   Check that the journal records the expected native ID, start position and
   rotation, finish component bounds and installed CSV hash. Compare finish
   behavior to those bounds before approving metadata. Component observations
   remain unapproved until reviewed.
3. Build the complete reviewed catalog from both inventories. Confirm the
   multiplayer picker can reach the first and last entry; test a catalog with
   more than 512 entries, including refresh failure and a changed snapshot.
4. Start two instances against the same local master and approved content
   directory. Verify the same revision is downloaded and loaded by both,
   readiness waits for native loading, and countdown releases input once.
5. Finish two successive races, then test retry/death, leave/rejoin, a map
   transition and readiness loss during staging. Verify names, results, input
   and collision restoration, and reject stale spawn grants after a transition.
6. Test cache reclamation with a small isolated fixture first. During game
   testing, verify the active staged map is retained and edited files survive.
   Stop the local master and confirm its worker exits before starting it again.

Retain failures and relevant logs. Automated fixture bounds and successful
CSV validation do not establish native loading or finish qualification.
