# Native multiplayer menu regression checks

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

`xmake run NativeMenuTextTests` covers Unicode truncation, malformed UTF-8 and
line-separator normalization. It does not prove font glyph coverage or rendering.

Run against the packaged mod and its matching UE4SS DLL in Neodash. Close the
game before using `tools/install.ps1`; do not hot-reload the C++ mod. UObject
cleanup from a mod destructor is not safe, and live unload is unsupported.

## Startup and input

1. Start a fresh game and reach the main menu. All eight entries, including
   MULTIPLAYER, must fit on screen.
2. Inspect UE4SS.log. `NativeMenuOwnedButtonClick` must register successfully
   after Unreal initialization, followed by `Button click handler ready.`
   There must be no early `ProcessEvent ... function is unavailable` failure.
3. Click MULTIPLAYER. The MP menu must open on the first click, and the log
   must include `Multiplayer selected.` The normal logo/menu must be hidden.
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

The optional CustomServer repair was installed after closing Neodash. On the
next Steam launch, both native HTTP hooks registered and the log confirmed
`Existing onlineManager configured.` The user then confirmed online access
and supplied a screenshot of the populated Hall of Fame leaderboard. This
verifies the base game's online service restoration, not RunwayMP room auth.
