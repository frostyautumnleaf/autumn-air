# air-desktop

Prototype of Autumn Air's desktop presence. See
[docs/DESKTOP_PRESENCE.md](../../docs/DESKTOP_PRESENCE.md) for what it proves and what it does not.

| Piece | Where | Status |
|---|---|---|
| Wayland overlay (layer-shell, click-through), cursor, companion | `src/wayland/overlay.rs` | tested on KWin and sway |
| KDE touch / pointer input, wlroots virtual pointer | `src/wayland/input.rs` | tested |
| Capability report | `src/wayland/caps.rs` | tested |
| Probe window (pointer vs touch events) | `src/wayland/probe.rs` | tested |
| Windows overlay and touch injection | `src/windows` | compile-checked only |
| macOS input to one app | `src/macos` | compile-checked only |
| Shared plan, drawing, input trait | `src/script.rs`, `src/sprite.rs`, `src/input.rs` | tested through the Wayland path |

```bash
cargo build
target/debug/air-desktop            # lists the subcommands
```
