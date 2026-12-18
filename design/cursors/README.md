# Agent cursors

The agent's own pointer for Autumn Air. It is a picture on the overlay, never the system cursor,
so the user keeps their pointer while the agent clicks and drags (see
[docs/DESKTOP_PRESENCE.md](../../docs/DESKTOP_PRESENCE.md)).

Two cursors, five states each (idle, hover, press, drag, think), tip at (16, 16) in a 64x64 box.
A user chooses one; both share the same hotspot, so switching needs no other change.

| # | Name | Kind | Idea |
|---|---|---|---|
| 1 | Leaflet | character | a single aspen leaf in amber, the leaf tip is the cursor tip |
| 2 | Pumpkin | classic | the usual arrow, flat orange `#ec8a2c` with a dark brown edge `#4a2208`, for people who want a normal-looking cursor |

Both have a pale outline so they read on dark and light backgrounds.

![All states: light background on the left, dark on the right](preview-states.png)
![Rendered by the native overlay, mid-click](preview-overlay.png)

## Files

- `svg/NN-name.svg`: animated (CSS), state set with `data-state`. For webviews.
- `svg/static/NN-name-STATE.svg`: stills, no CSS, for native renderers such as resvg.
- `cursors.json`: id, group (`character` or `classic`), hotspot, accent colour, file names.
- `cursors.html`: gallery with a scripted glide, click and drag demo.
- `src/build.py`: the source of all of the above. `python3 src/build.py` rebuilds them and
  removes files of designs that no longer exist.

The overlay currently uses one still plus its own press scale and click ripple; the per-state
stills are there for renderers that want to swap art per state. The ripple, hover ring and press
dot use the cursor's accent colour.
