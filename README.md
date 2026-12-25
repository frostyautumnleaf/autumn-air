# Autumn Air

An autumn spirit that lives on your desktop. It watches your screen as live video, hears you speak, and
acts with a cursor of its own, so your mouse stays yours.

- **Starts in the middle of the screen** as the Mistral companion with Start, Settings and Quit.
- **Start** launches the inference backend ([strata-autumn-edition](https://github.com/frostyautumnleaf/strata-autumn-edition))
  with the chosen model; the companion floats to the top middle of the screen.
  Settings can install that backend for you (download, build) and update it when there are new changes.
- **Another PC's model**: `autumn-air --server` on a PC with a strong graphics card shares its model with the local
  network; on the other PC, **Connect to a server** and the server's local address does the thinking there
  ([docs/PROGRAM.md](docs/PROGRAM.md#using-another-pcs-model-server-and-connect)). With `--autumnengine` the server runs the
  model on [autumn-engine](https://github.com/frostyautumnleaf/autumn-engine) instead, which it installs by itself.
- **The model sees a live video of the desktop** (24 frames a second by default, the screen's own size) and **hears you**:
  speech is turned into text by Whisper on the CPU and arrives together with the video, stamped with when you spoke.
  The video is made on the GPU (Vulkan compute shaders do the JPEG compression) and read on the GPU (nvJPEG and a patch
  kernel in strata-autumn-edition's picture reader); there is a CPU fallback.
- **It can act**: wait, click, double-click, hold, drag, scroll, press keys, put boxes around things to show you where
  they are, draw (with named drawings it can edit), take screenshots, write
  on the screen (streamed letter by letter with a quill), and type into the app you are using. Any
  number of these can be chained in one answer, with a delay between them. With several monitors it can
  also swap between them: the companion, its cursor and the video feed move to the other monitor.
- **It runs forever on a small context.** Strata keeps a snapshot of the prompt at named points
  ([docs/AGENT_ANCHORS.md](https://github.com/frostyautumnleaf/strata-autumn-edition/blob/main/docs/AGENT_ANCHORS.md)
  in strata-autumn-edition), so each step only reads the new video and text; the latest 100 requests (what
  you said or typed and what it answered, no video) are the only memory that is carried over.

Documentation:

- [docs/PROGRAM.md](docs/PROGRAM.md): installing, running, configuring, how it works, the tools
- [docs/DESKTOP_PRESENCE.md](docs/DESKTOP_PRESENCE.md): showing the companion above the desktop on Wayland and
  acting without taking the user's pointer
- [design/companions](design/companions): animated floating companions (Mistral, Drift)
- [design/cursors](design/cursors): the agent's cursors: Leaflet (a leaf) and Pumpkin (a plain orange arrow)

```sh
./run.sh                 # builds it the first time, then starts it: Start / Settings / Quit
./run.sh --auto-start    # every option is passed on; see ./run.sh --help
```

`run.sh` needs [Rust](https://rustup.rs). It finds strata-autumn-edition if it is next to this folder, in `$STRATA_ROOT`
or in `~/strata-autumn-edition`. To build by hand: `cargo build --release`, then `target/release/autumn-air`.

Crates: `air-core` (settings, tools, the agent loop, the backend), `air-stage` (everything that is drawn),
`air-desktop` (the platform layer: Wayland overlay, screen capture, input), `air-speech` (Whisper on the CPU),
`autumn-air` (the program).

The type is DM Sans and Fraunces, both under the SIL Open Font License (copies in `crates/air-stage/assets/fonts`).
