# Desktop presence: companion overlay, agent cursor, input

How Autumn Air shows the companion on top of the real desktop, gives the agent its own
cursor, and still clicks and drags real apps, without taking over the user's pointer.
Wayland is the hard case, so most of this is about Wayland.

Status labels used below, because most platforms here were not run:

- **Tested**: run on this PC (KDE Plasma 6.8 on Wayland, KWin 6.8.4) or in an isolated compositor on it.
- **Compile-checked**: builds for the target from Linux, never run there.
- **Researched**: from documentation and bug trackers only. Sources at the end.

## The idea in three parts

1. **Overlay.** A transparent, always-on-top, click-through surface that draws the companion
   and the agent cursor.
2. **Agent cursor.** Only a picture on the overlay. It is never the system pointer, so the
   user's own cursor is not touched. Two cursors live in [`design/cursors`](../design/cursors): Leaflet, a leaf-shaped character cursor, and Pumpkin, a plain orange arrow for users who want a normal-looking pointer. The user picks one in settings; the overlay only needs the file and the hotspot.
3. **Input.** The real click, sent separately, through the path that least disturbs the user.
   The picture and the click are driven from one script, so they agree.

Because the cursor works on the real desktop, the click really lands on the user's apps. The
overlay glides to the target first, so the user sees where the agent is about to act.

## Input ladder (pick the first that works)

| Rung | What | Moves the user's pointer? |
|---|---|---|
| 1. Semantic action | AT-SPI `DoAction` (Linux), UI Automation `Invoke` (Windows), Accessibility `AXPress` (macOS) | No. No input device at all. |
| 2. Touch | KWin fake input touch, portal `NotifyTouchDown/Motion/Up`, Windows touch injection | Not on KDE (tested). Windows is unverified: Microsoft says touch can update the logical cursor position. |
| 3. Lend the pointer | Virtual pointer / `SendInput` / XTEST, then move it back | Yes, briefly. Last resort. |

Rung 1 is the safest and works across every compositor, but only for apps that expose their
controls to accessibility. Rung 2 covers plain clicks and slider drags. Rung 3 is needed for
hover menus, right click, scroll and text selection on compositors that offer nothing better.

Touch is not a mouse. Taps and slider drags work. In browsers a touch drag pans the page rather
than selecting text, there is no hover, and right click needs a long press. The input layer
should choose the rung per action.

## Wayland, compositor by compositor

| Compositor | Overlay | Input without the user's pointer |
|---|---|---|
| **KDE Plasma (KWin)** | `zwlr_layer_shell_v1` v5, overlay layer. **Tested** on the real session. | `org_kde_kwin_fake_input` v6, touch. **Tested** on the real session and in an isolated KWin. |
| **sway, Hyprland, labwc, river** (wlroots) | `zwlr_layer_shell_v1`. **Tested** on sway 1.12 (headless). Others researched. | wlroots 0.20 has `zwlr_virtual_pointer` and no virtual touch (checked in the library). The virtual pointer moves the pointer (**tested**, that is the control run). So: rung 1, else rung 3. |
| **GNOME (Mutter)** | No layer-shell for apps. Use a GNOME Shell extension, or an XWayland override-redirect window. **Researched, not tested.** | Portal `RemoteDesktop` has `NotifyTouchDown/Motion/Up` (the method names are present on this PC's portal; GNOME's behaviour not tested). Needs a one-time user approval, and a restore token avoids asking again. |
| **COSMIC and others** | Layer-shell is expected. `air-desktop caps` checks at run time. | Unknown: run `caps`. |
| **X11 / XWayland** | Override-redirect window with an empty input shape, `_NET_WM_STATE_ABOVE`. Not built. | XInput2 can create a second master pointer (`xinput create-master`) and XTEST can drive it, which gives a real second cursor. Not built. |

`air-desktop caps` prints which of these a running compositor offers and which path would be
used. It is the decision point, so the app does not need to guess from the desktop name.

### The portal path (any compositor that has it)

`xdg-desktop-portal` is the sanctioned route when there is no compositor-specific protocol:

- `ScreenCast` + PipeWire to watch the screen (the model needs this anyway).
- `RemoteDesktop` to inject input, including touch. Ask for `persist_mode` and keep the restore
  token so the dialog appears once.
- Researched: persistence works on GNOME and KDE, tokens are single use (use the new one each
  time), and wlroots has no portal for it in mainline (a draft xdg-desktop-portal-wlr change
  exists).

## What was tested, and what it showed

Run with `crates/air-desktop` (below). Probe = a small window that prints whether pointer events
or touch events arrived.

1. **Overlay on KWin and sway.** Two layer-shell surfaces on the overlay layer, empty input
   region. A window underneath still received the clicks (click-through works). Screenshot
   taken with grim on headless sway.
2. **Touch does not move the pointer.** In an isolated KWin 6.8, an agent tap and a 30-step drag
   arrived as touch events only. The control run, the same actions with the fake *pointer*,
   arrived as pointer events (the real pointer would have moved).
3. **On the real KDE session**, tap and drag landed exactly where the cursor was drawn (tap at
   680,420 hit a test panel at its local 180,120). While I ran it the user's own mouse was
   moving across the panel and its path stayed smooth through the touches, with no jump to the
   touch points. The injected input was confined to my own test panel, not other apps.
4. **KWin accepted fake input from a plain binary with no prompt and no desktop file.** That is
   convenient, and it also means any local program can do the same on this system.
5. **Capability churn.** KWin creates the virtual touch device when the client authenticates and
   removes it when the client disconnects. Apps see a touch capability appear and disappear. The
   first tap sent before apps bound `wl_touch` was lost. So keep one connection open for the
   whole session and wait a moment after connecting (the driver waits 400 ms).
6. **Coordinates.** Overlay and input both use global logical pixels, so they agree. Checked
   with one output at scale 1. Multiple monitors with offsets (this PC has DP-1 at 0,0 and
   HDMI-A-1 at 1920,0) and fractional scaling are not tested. `wp_fractional_scale` and
   `wp_viewporter` are available for sharp drawing on HiDPI.
7. **Cost.** About 4 ms per frame to rasterise both surfaces in a debug build, 30 fps for the
   companion.
8. **The companion's animated SVG** renders in resvg (static pose, no CSS animation), so the
   native overlay animates it by transforming a still. To use the CSS animations as designed,
   show the companion in a webview window (see "Recommended shape").

Not tested: Windows, macOS, GNOME, X11, Hyprland, multi-monitor, fractional scale, keyboard
input, scrolling, screen capture, the portal path.

## Real desktop: guardrails

The cursor acts on the user's actual apps, so the surrounding behaviour matters as much as the
click:

- **Show intent first.** Glide to the target, hover, then act. The scripted plan already does
  this (about 1.2 s glide, then a press).
- **Yield to the user.** Pause the agent when the user's own input is active
  (`ext_idle_notifier_v1` is present on KWin and wlroots), and never type while the user is typing.
- **A stop control that always works.** A global shortcut (portal `GlobalShortcuts`) or a visible
  button on the companion.
- **Confirm the sensitive ones**: sending, buying, deleting, installing, anything that enters
  credentials. The agent should ask in the companion's bubble first.
- **Verify after acting.** Take a fresh screenshot and check the result before the next step.
- **The model sees the agent's cursor and drawings, not the companion.** The companion is a window
  of its own, and only that one is left out of the capture: KWin 6.6 and newer can
  (`src/wayland/kwin.rs`), wlroots compositors cannot. Windows has `SetWindowDisplayAffinity`, macOS
  an excluded window in ScreenCaptureKit's filter. See "The companion is not in the model's
  pictures" in PROGRAM.md.
- **Keyboard goes to the focused window.** A touch tap can focus the target, then typing follows.
  There is no separate agent keyboard, so typing needs the user to be idle.

## Windows

- **Overlay (compile-checked).** `src/windows`: layered popup window with `WS_EX_LAYERED`,
  `WS_EX_TRANSPARENT`, `WS_EX_TOPMOST`, `WS_EX_TOOLWINDOW`, `WS_EX_NOACTIVATE`, per-pixel alpha
  through `UpdateLayeredWindow`, and `WDA_EXCLUDEFROMCAPTURE` for a window that has to stay out of
  recordings (the companion's; not the one with the cursor and the drawings).
- **Input (compile-checked).** Touch injection (`InitializeTouchInjection`, `InjectTouchInput`).
  Verify that the user's cursor does not jump, and that elevated windows need UIAccess.
  Also available: UI Automation `Invoke` (rung 1).
- Make the process per-monitor DPI aware so overlay and injection share physical pixels.

## macOS

- **Input (compile-checked).** `src/macos`: `CGEventPostToPid` with a private event source posts a
  mouse event straight to one app, so the visible cursor does not move. Needs the Accessibility
  permission. Reports say Chromium ignores plain posted mouse events for web content, so use
  Accessibility `AXPress` there.
- **Overlay (not built).** A borderless clear `NSWindow`, level above normal windows,
  `ignoresMouseEvents = true`, `collectionBehavior = canJoinAllSpaces | fullScreenAuxiliary |
  stationary`; the companion in a window of its own, left out of the capture by ScreenCaptureKit's
  filter (`sharingType = .none` is reported to be ignored since macOS 15). In Tauri: `transparent`, `always_on_top`,
  `set_ignore_cursor_events(true)`, `macOSPrivateApi`.
- Screen capture needs the Screen Recording permission.

## Other Linux distros

The code does not care about the distro, only about the compositor, so `caps` is what matters.
Packages needed at run time: a Wayland compositor with layer-shell (KDE, sway, Hyprland, labwc,
COSMIC), `xdg-desktop-portal` plus its backend (`-kde`, `-gnome`, `-wlr`, `-hyprland`),
PipeWire, and `at-spi2-core` for rung 1. GNOME needs the extension or XWayland route above.
Immutable and Flatpak setups reach the portals the same way.

## Recommended shape

- **One Rust core** that owns the plan (`script.rs`), the cursor art, and the input ladder.
  Platform pieces implement two small traits: draw the picture, and `AgentInput`.
- **Companion as a webview window** (Tauri): the SVG/CSS designs run unchanged. Flags:
  transparent, no decorations, always on top, skip taskbar, `set_ignore_cursor_events(true)`.
  On Linux/Wayland turn that GTK window into a layer-shell surface with `gtk-layer-shell`
  (not tested here; the library is not installed on this PC). On GNOME use the extension route.
- **Agent cursor on the native overlay** where available (cheap, exact placement, tested), or in
  the same webview where not.
- Keep `air-desktop caps` as the single place that decides which path runs.

## Try it

```bash
cd crates/air-desktop && cargo build
B=target/debug/air-desktop
$B caps                                   # what this compositor offers
$B probe --layer 500,300,360,240 --seconds 9 &
$B overlay --input kwin-touch --start 1100,700 --target 680,420 --drag-to 820,520 --seconds 6.5
$B overlay --cursor-svg ../../design/cursors/svg/static/02-pumpkin-idle.svg --hotspot 16,16 --accent 232,137,43
```

The first command line to probe puts a small panel at a known place, so a real-desktop run only
ever clicks inside it. Do not aim `--target` at other apps unless you mean to click them.

## Sources (researched items)

- KWin fake input protocol and authentication: [protocol](https://wayland.app/protocols/kde-fake-input), [KWin backend](https://lxr.kde.org/source/plasma/kwin/src/backends/fakeinput/fakeinputbackend.cpp)
- Portal RemoteDesktop persistence: [portal docs](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html), [KDE bug 480235](https://bugs.kde.org/show_bug.cgi?id=480235)
- libei portal tracking (wlroots listed as not planned): [libei issue 1](https://gitlab.freedesktop.org/libinput/libei/-/issues/1), draft [xdg-desktop-portal-wlr RemoteDesktop](https://www.github.com/emersion/xdg-desktop-portal-wlr/pull/263)
- Layer-shell in Mutter: [mutter issue 973](https://gitlab.gnome.org/GNOME/mutter/-/issues/973) (sources disagree on recent experimental support; check the installed version)
- KWin overlay layer vs fullscreen windows: [KDE bug 510544](https://bugs.kde.org/show_bug.cgi?id=510544)
- macOS posted events and Chromium: [Cua driver limits](https://cua.ai/docs/cua-driver/reference/limits)
- Windows touch injection: [InjectTouchInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-injecttouchinput), [notes](https://learn.microsoft.com/en-us/previous-versions/windows/hardware/design/dn613882(v=vs.85))
