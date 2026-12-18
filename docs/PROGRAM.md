# The Autumn Air program

## What you need

- a Wayland desktop. Tested on a wlroots compositor (sway) and KDE Plasma. The overlay needs
  `zwlr_layer_shell_v1`, which KDE, sway, Hyprland and most others offer (GNOME does not).
- **strata-autumn-edition**, built (`build/strata`, and `build-vision/bin/strata-vision` for video).
  Autumn Air finds it in `~/strata-autumn-edition`, `~/.local/share/strata-autumn-edition`, the folder named
  by `STRATA_ROOT`, or `[strata] root` in its settings.
- a **Qwen3.5 / Qwen3.6 GGUF with its vision file** (`mmproj*.gguf` in the same folder). The model must read
  video, so a model without a vision projector is refused with a message. Dense Qwen3.5 models work since
  strata-autumn-edition gained dense Qwen3.5 support; the 4B is fine to try, a bigger model is better at
  pointing at things.
- an NVIDIA GPU for Strata (the backend's requirement, not Autumn Air's).
- for speech: a microphone. The Whisper model (`base.en`, 60 MB by default) is downloaded into the Autumn Air
  folder the first time it is needed. It runs on the CPU only, so the GPU stays with the agent.

## The folder

Everything that is not the program is in one folder: `autumn_air` in the system's config folder
(`~/.config/autumn_air` on Linux). `AUTUMN_AIR_HOME` or `--home DIR` change it. Delete the program and
reinstall any time: settings, models, history and screenshots stay.

```
autumn_air/
  config.toml        settings (written by the Settings screen; every key is optional)
  models/            GGUF models (with their mmproj) found without any setting
  whisper/           Whisper models
  screenshots/       what the agent's screenshot tool saved
  strata/            tokenizer packs and run configs Autumn Air makes for Strata
  state/history.json the latest 100 requests with the agent's answers (no video)
  state/screencast_token_<monitor>   the remembered answer of the screen sharing dialog, one for each monitor (KDE, GNOME)
  logs/              autumn-air.log, strata.log
```

## Running

```sh
autumn-air                 # the companion in the middle of the screen: Start, Settings, Quit
autumn-air --auto-start    # start the backend at once
autumn-air --model FILE    # a model for this run only
autumn-air --no-input      # the agent may write and draw but never click or type
autumn-air --no-speech     # do not listen
autumn-air --backend URL   # use a Strata server that is already running (testing)
autumn-air --speech-wav F  # play a WAV file as the microphone (testing)
```

**Start**: the companion floats to the top middle of the screen and shows the progress ("loading the
model onto the GPU"). When the backend answers it becomes a small icon with a status dot. Click it for the
panel: a text box to type to the agent, Pause/Resume, Settings (applied on the next Start) and Stop. Stop
shuts the backend down and the companion returns to the middle of the screen. The panel closes by itself when
the agent is about to click or type, so the keyboard goes to the app and not to the panel.

**Settings**: companion (Mistral, Drift), the agent's cursor (Leaflet, Pumpkin), AI model, screen, video
frames a second, video size (the screen's own size by default), context size, KV cache type (fp8 default), requests kept, speech on/off,
Whisper model, microphone, whether the agent may click and type, the model folder, and where
strata-autumn-edition is.

## How it works

Every step the program takes the video frames since the last step (**the same size as the screen**, 1920x1080
on a 1080p screen; Settings > Video size can scale it down; frames are thinned to a token budget of six
frame groups, which is about 12 000 tokens at 1080p), what you said or typed, and the list of what the agent has on screen, and sends it to the
model as the **last message** of a chat: `system prompt`, then the history (your latest 100 requests with the
agent's tool calls and their results), then this last message. The backend is told (`strata_anchors:
["system", "last_message"]`) to keep prompt snapshots at the system prompt and at the start of the last message.
The next step therefore finds the cache at "system + history" and reads only the new tail (the new video, the
words and the answers added to the history). Once the history is full (100 requests), dropping the oldest one
moves everything after it, so the step that does that re-reads the history once (a second or two); the steps
in between cost only the new tail. The context never grows past the system prompt, 100 requests and one step
of video, so a small context size is enough.

The video part is a `video_frames` content part (`[{"t": seconds, "jpeg": base64}]`), added to
strata-autumn-edition for this. Frames come from the compositor (wlr-screencopy on sway-like compositors; on
KDE and GNOME the screen sharing portal, which asks you once) and are never stored.

Speech: the microphone is read at 16 kHz mono, an energy detector with hysteresis finds the start and end of
an utterance, Whisper (CPU) turns it into text, and the text arrives with the second the speech started and
ended. While you are speaking the agent is told so and waits for you to finish.

The agent acts with these tools (coordinates 0 to 1000 across and down the screen; every call takes
`delay_ms`, a pause before it):

| tool | what it does |
| --- | --- |
| `wait` | nothing to do; sleeps, and is cut short when you speak or type |
| `click` | one left or right click |
| `click_hold` | press and hold for some milliseconds |
| `drag` | press, move through several points taking a given time for each, release |
| `draw` | a stroke with a colour and thickness, in a **named drawing**; `draw_erase_stroke`, `draw_clear`, `draw_move` edit it |
| `screenshot` | the cursor goes to the first corner, then the second, a translucent rectangle is drawn, and the picture is saved in `screenshots/` (the overlay hides for a moment so the picture is of your desktop only) |
| `text_write`, `text_move`, `text_clear` | named text boxes written letter by letter, with a quill; the way the agent talks to you |
| `type_text` | types into whatever has the keyboard focus (optionally presses Enter) |
| `switch_monitor` | only with two or more monitors: go and work on another one, by name, number or "next" (see below) |

What the agent has drawn and written stays in its context (a list of drawings and text boxes is part of
every step). Without a request from you in the last ten minutes the agent may not click, drag or type; it can
only wait, write, draw and take screenshots.

## Several monitors

With two or more monitors the agent gets `switch_monitor`. Monitors are numbered from the left (1, 2, ...) and the
agent is told the list and which one it is on in every step. When it switches:

- the companion, the agent's cursor and everything it draws and writes move to the new monitor, and the
  companion floats to the top middle of it;
- the video feed is that monitor's, at that monitor's own size (the old feed is dropped, so one video never mixes
  two screens), and screenshots are taken from it;
- clicks and typing go to that monitor (coordinates 0 to 1000 mean the monitor it is on);
- drawings and text boxes belong to the monitor they were made on: they are not shown elsewhere, the agent is
  told what it keeps on the other monitors, and they are there again when it comes back.

The result of the call says when the overlay is on the new monitor and whether the first picture of it arrived.
On KDE and GNOME the screen sharing dialog is about one monitor, so the first switch to a monitor asks you to
share that one (the answer is remembered per monitor); until you do, the agent is told that no picture has arrived.
**Settings > Screen** moves the companion to another monitor right away while it is idle in the menu, and it
starts there (`--monitor NAME` does the same from the command line).

## Support

| | Linux/Wayland: wlroots | KDE Plasma | GNOME | Windows | macOS |
| --- | --- | --- | --- | --- | --- |
| overlay (companion, cursor, drawings) | yes | yes | no layer-shell | prototype only | prototype only |
| screen capture | wlr-screencopy | portal + PipeWire (asks once) | portal | not wired in | not wired in |
| the agent's own pointer | moves the one pointer of the seat (virtual pointer) | separate touch device (right click = long press) | not available | prototype | prototype |
| typing | virtual keyboard | fake input keyboard | not available | prototype | prototype |

Typing uses the keyboard layout from `XKB_DEFAULT_LAYOUT`, `AUTUMN_AIR_LAYOUT` or KDE's `kxkbrc` (default `us`).
