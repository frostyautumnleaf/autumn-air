# The Autumn Air program

## What you need

- a Wayland desktop. Tested on a wlroots compositor (sway) and KDE Plasma. The overlay needs
  `zwlr_layer_shell_v1`, which KDE, sway, Hyprland and most others offer (GNOME does not).
- **strata-autumn-edition**, built (`build/strata`, and `build-vision/bin/strata-vision` for video).
  **Settings > Backend (Strata) > Install** downloads and builds it for you (see "Installing and updating the
  backend" below). If you have it already, Autumn Air finds it in `[strata] root` of its settings, the folder
  named by `STRATA_ROOT`, the `strata-autumn-edition` folder inside the Autumn Air folder (where Install puts it),
  `~/strata-autumn-edition` or `~/.local/share/strata-autumn-edition`.
  Install and Update also build Strata's Gemma 4 / Muse-Glimmer engine (`build-gemma/strata-gemma`, a small
  separate build; if it fails the install goes on and the log says so). **Gemma 4 (E2B / E4B)** is an agent model too:
  Strata's Gemma engine reads each frame as a picture with its timestamp (Gemma 4's own way of reading video),
  so a step sends a few frames at full detail (the automatic budget is four pictures; the settings' video token budget
  changes it) instead of a Qwen-sized clip, and the engine does not keep the pictures of an earlier step.
- optional: a **LoRA adapter** (a llama.cpp adapter GGUF, such as the `adapter.gguf` of each step of an Autumn Conditioning
  training run). **Settings > Model > LoRA** lists the adapters it finds, like the model list: in `<Autumn Air folder>/loras`,
  the LoRA folder of the settings (`[model] lora_dirs`, searched up to three folders deep, so `run/checkpoint-250/adapter.gguf`
  is found), the model folders and the chosen model's folder. The chosen one (`[model] lora`, or `--lora FILE` for one run,
  also with `--server`) is passed to Strata as `--lora` when Start runs. Strata loads adapters on Qwen4 and Gemma 4 models
  only, so for any other model Start refuses with a message; an adapter made for another architecture is refused too.
  Checked with Strata's Gemma engine against llama.cpp with the same adapter (see Strata's docs/GEMMA_ENGINE.md); not
  yet run end to end on Qwen4 (the graphics cards were busy training).
- a **Qwen3.5 / Qwen3.6 / Qwen4 or Gemma 4 GGUF with its vision file** (`mmproj*.gguf` in the same folder). The model must
  read the screen, so a model without a vision projector is refused with a message. Dense Qwen3.5 models work since
  strata-autumn-edition gained dense Qwen3.5 support; the 4B is fine to try, a bigger model is better at
  pointing at things.
- an NVIDIA GPU for Strata (the backend's requirement, not Autumn Air's). The video is made and read on the GPU
  (see "The video is made and read on the GPU" below); Autumn Air's own part of that needs any Vulkan GPU.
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
  strata-autumn-edition/   the backend, when Settings > Install put it here (its own git checkout)
  autumn-engine/     the other backend, when the server was started with --autumnengine (its own git checkout)
  state/history.json the latest 100 requests with the agent's answers (no video)
  state/screencast_token_<monitor>   the remembered answer of the screen sharing dialog, one for each monitor (KDE, GNOME)
  logs/              autumn-air.log, strata.log, strata-setup.log (the install and update output);
                     autumn-engine.log and autumn-engine-setup.log with --autumnengine
```

## Running

`./run.sh` in the repository builds the program the first time (a few minutes) and starts it; everything you give it
is passed on, so `./run.sh --auto-start` is the same as `autumn-air --auto-start` below. It also looks for
strata-autumn-edition in a folder called `strata-autumn-edition` (or `Strata-Laminated`) next to the repository or one
level above it, so that needs no setting.

```sh
autumn-air                 # the companion in the middle of the screen: Start, Settings, Quit
autumn-air --auto-start    # start the backend at once
autumn-air --model FILE    # a model for this run only
autumn-air --no-input      # the agent may write and draw but never click or type
autumn-air --no-speech     # do not listen
autumn-air --backend URL   # use a Strata server that is already running (testing)
autumn-air --server        # no window: share this PC's model with the local network (see below)
autumn-air --server --port 19000   # ... on another port (default 18766)
autumn-air --server --autumnengine # ... with autumn-engine running the model instead of Strata (see below)
autumn-air --speech-wav F  # play a WAV file as the microphone (testing)
autumn-air --setup         # no window: install strata-autumn-edition, or build what changed in the copy that is there
autumn-air --check F       # no window: try the model on the tasks of F and say how many it got right (see below)
autumn-air --prompt F      # write the system prompt and the tools the model gets to F (to make training data with)
```

**Start**: the companion floats to the top middle of the screen and shows the progress ("loading the
model onto the GPU"). When the backend answers it becomes a small icon with a status dot. Click it for the
panel: a text box to type to the agent, Pause/Resume, Settings (applied on the next Start) and Stop. Stop
shuts the backend down and the companion returns to the middle of the screen. The panel closes by itself when
the agent is about to click or type, so the keyboard goes to the app and not to the panel.

**Look ("Hearth")**: a dark bark card with an amber edge, a serif title and one clear action a screen. The menu
shows two status pills (the model, the backend); a start that cannot work (no model, ...) shows a callout with the reason
and an "Open Settings" action instead of a broken window; loading is a checklist (preparing the model, starting the
engine, loading it onto the GPU) with the time; the floating icon is the companion with a coloured status dot (green
watching, amber thinking, blue listening, grey paused, red problem). The type is DM Sans and Fraunces (SIL Open Font
License, bundled in `crates/air-stage/assets/fonts`); a system font fills in characters they lack.

**Colours**: Settings > Look > Colours switches every window between Autumn (amber on bark, the default) and Blue (the same
art with red and blue swapped; red things such as Stop stay red). It shows at once in the settings window and is kept
in `theme = "autumn"` or `"blue"` in `config.toml`. The agent's cursor (with its trail, click ripples and quill) follows the theme;
what it draws and writes on the screen keeps the colours the agent chose.

**Settings** has six tabs in a sidebar (Look, Model, Video, Voice, Agent, Backend), each setting with a hint under its name;
a dot on Backend and a card in the sidebar tell when Strata has new changes or is installing. What they hold: companion (Mistral, Drift), the agent's cursor (Leaflet, Pumpkin), AI model, screen, video
frames a second, video size (the screen's own size by default), whether the video is made on the GPU (on by default), context size, KV cache type (fp8 default), requests kept, speech on/off,
Whisper model, microphone, whether the agent may click and type, whether the text it writes on the screen has a dark box
and an amber outline behind it (**off** by default: only the letters, with a soft shadow; `[agent] text_frame` in
`config.toml`), the model folder, where strata-autumn-edition is, and the backend's Install / Check for updates / Update button.

## Using another PC's model (server and Connect)

A PC with a strong graphics card can do the thinking for a weaker one. Only the model is shared: the screen, the
keyboard and the pointer stay on the PC you sit at. It captures its own screen, sends the video with every request,
and does what the model's answer says (click, type, draw), exactly as when the model runs locally.

**On the strong PC** (a Linux PC with an NVIDIA card, the CUDA toolkit, git, cmake and a model; no desktop needed):

```sh
autumn-air --server                 # the model of the settings, or the first usable model found
autumn-air --server --model FILE    # a particular model
autumn-air --server --port 19000    # another port than 18766
```

If strata-autumn-edition is not there yet, the server installs it first, with no button to press: it downloads it
into `strata-autumn-edition` in the Autumn Air folder (`~/.config/autumn_air`, or the folder of `--home`) and compiles
the engine and the video reader for the card, the same as Settings > Backend > Install, logging the progress (about
five minutes the first time; the next start skips it). A copy that is already installed and built is used as it is.
It then starts Strata like Start does (same settings: context size, KV cache type, GPU), logs the progress and then
"ready. On another PC, press Connect and type 192.168.1.20". Stop it with Ctrl-C; that also stops Strata.

How the server uses the graphics cards: with `--server` the default is **every card Strata can use** (NVIDIA, compute
capability 7.5 or newer, 8 GB or more), and with two or more the model is split over them in layers
(`"layer_split": "auto"`, Strata's pipeline split: [docs/MULTI_GPU.md](https://github.com/frostyautumnleaf/strata-autumn-edition/blob/main/docs/MULTI_GPU.md)),
so a model that is too big for one card still runs. The log says which cards ("graphics cards for Strata: 0, 1, 2 (the model
is split over them)"). `--gpus 0,2` names the cards, `--gpus all` forces all, and `[strata] gpu` in `config.toml` takes a number,
a list (`[0, 2]`), `"all"` or `"auto"` (the default: card 0 in the desktop program, every usable card in server mode). The
desktop program keeps to card 0 unless told, because that card draws your screen.

Gemma 4 (`gemma4`): `strata-gemma` on one card (the first card picked), started with `--model`, `--mmproj`, the chosen LoRA
(`--lora`) and, when an `mtp-*.gguf` (Gemma 4's own small drafter, architecture `gemma4-assistant`) sits next to the model,
`--mtp` with `draft` words guessed ahead (at most 3: 2, 3, 4 and 6 were measured and 3 was the fastest; about 1.5x
faster writing, the same text distribution). A LoRA that is not merged costs speed (68 instead of 91 words a second on an
RTX 5070 Ti), MTP gets most of it back. The agent's thinking setting is passed as it is. Prompts are read in chunks of
2048 tokens (`--chunk`), and when more than one card is picked the other cards each hold a copy of the picture tower
(`--vision-gpus`): the first card reads the prompt, the others encode the four pictures of a step. One step (four 1280x720
frames, ~1800 prompt tokens) took 16 s on three RTX 3060 before this and 2.0 s after; a `--chunk` or `--vision-gpus` in the
config's extra arguments wins.

Models: a Qwen3.5 / Qwen3.6 family model (dense or MoE) with its `mmproj` file, or **Qwen4-35B-A3B** (`qwen4exp`, files in
one or two parts). Qwen4 runs on a second engine build that Strata compiles for its shape (`build-q4lite`), and needs a pack
(a small index, about 0.8 GB, made once beside the model files with Strata's `iq_pack.py`) and an expert profile; the program
builds the engine as part of the install when the chosen model is a Qwen4, and makes the pack the first time the model starts.

Engine settings in `config.toml` under `[strata]`: `prefill` (the prompt chunk, `"auto"`; Qwen4 uses 4096), `kv` (Qwen4 reads a
prompt about 1.5x faster with fp16 than with fp8, so a Qwen4 run uses fp16 where `kv` is the default fp8), `draft` (Qwen4 only:
how many words the model's own draft layer guesses ahead, **4**; 0 turns drafting off; a file without a draft layer runs
without), `layer_split` (over several cards: `"auto"` by free memory, or the first layer of each later card, `"17,34"`; the
automatic split does not know a card is clocked down or power-capped, so that card should get fewer layers: with GPU 2 locked
to 800 MHz, `"17,34"` read a 12k-token prompt in 5.3 s instead of 6.4 s), `--ple-io direct` is always passed to a Qwen4 (its
n-gram tables are read from the SSD), `args = ["--pool-workers", "16"]` (more engine arguments, added after the program's) and `[strata.env]`
(`STRATA_SPLIT_OWN = "1"`, more environment variables for the engine). The draft layer is made once from the model file
(`mtp-rt` beside the pack); Strata packs the Swift fine-tunes' draft block, which the model marks as compressed attention, by
letting it attend densely over its recent window. Measured on three RTX 3060 with Swift-Qwen4-35B-A3B-Q8_K_XL: 60-72% of the
drafts accepted, 62-73 tokens/s instead of 51.

### autumn-engine instead of Strata: `--autumnengine`

```sh
autumn-air --server --autumnengine                 # installs autumn-engine the first time, then runs the model on it
autumn-air --server --autumnengine --model FILE
autumn-air --setup --autumnengine                  # only install it, or bring the installed one up to date, then end
```

The server then uses [autumn-engine](https://github.com/frostyautumnleaf/autumn-engine) in place of strata-autumn-edition,
which is neither needed nor installed. The first time it downloads the engine into `autumn-engine` in the Autumn Air
folder and compiles it for the oldest graphics card of the PC (a few minutes, logged like Strata's install); later starts
use it as it is, and compile again only when its source or the cards changed. `AUTUMN_ENGINE_ROOT` names a copy of your own to
use instead. Nothing changes for the PCs that connect: the same address, requests and live video.

It needs Linux, an NVIDIA card with the CUDA toolkit (`nvcc`), git, make, a C++ compiler and the headers of libpng and
libjpeg; what is missing is named. It needs no Python and no pack: the model file is read as it is.

- **Models**: Qwen4 (`qwen4exp`) in Q8 or Q6_K, on up to three cards and the processor, and the small dense Qwen3.5 models
  (`qwen35`: 0.8B, 2B, 4B) on the first card picked. For another model (Gemma 4, Muse-Glimmer, a Qwen3.5 MoE) it says that it
  cannot run it; the list a connected PC sees has only the models it can.
- **Settings**: the context size, the model, the cards (`--gpus`) and the LoRA adapter (Qwen4) are used like with Strata. The
  KV cache is always fp16. `draft = 0` turns a Qwen4's own drafting off. The prompt chunk, the layer split, `args` and
  `[strata.env]` are Strata's and are not passed on.
- The program without `--server` always uses Strata; there the option is refused with a message.

Building a server-only program: `cargo build --release --no-default-features` leaves out the desktop (Wayland overlay,
screen capture) and the microphone (ALSA, Whisper), so the PC needs none of their system libraries; it only runs with
`--server`. `--features desktop` adds the overlay without the microphone.

**On the other PC**: the menu has a **Connect to a server** button. Type the address of the server PC (`192.168.1.20`,
or `192.168.1.20:19000` for another port; the last one used is remembered) and press Connect. The program checks that
it is an Autumn Air server, takes the model, and runs as usual: the panel shows a pill "on 192.168.1.20", the agent uses
the server's context size, and Stop lets the server go (it keeps running for the next PC; closing the program does the same).

**Settings while connected are the server's.** The **Model** tab then lists the server's own models and adapters
(files on the server PC), its context size, KV cache type, graphics cards (`auto`, `all`, `0,1`), prompt chunk and drafting
words; the **Server** tab (the Backend tab of a PC that runs its own model) shows what the server is doing, has the
layer split, and the **Restart server** button. Save keeps changed server settings on the server (in its `config.toml`,
for the next start); Restart server saves them and restarts the model with them: the run ends, the tab shows
"Restarting" with the server's progress, and the program connects again by itself once the server is back and the
Settings are closed. A start that does not work (a context too big for the cards, say) leaves the server up with the
reason shown, so the settings can be corrected and the server restarted. The Look, Video, Voice and Agent tabs stay this
PC's own (the screen, the frames, the microphone are here); "Requests kept in memory" moves to the Agent tab while connected.
Only the PC that is using the server may change its settings or restart it; anyone on the network may look at them
(`GET /autumn/settings`; `POST /autumn/settings` and `POST /autumn/restart` need the server held by that PC). While the
model loads, requests are answered with 503 and the reason.

How it is kept to the local network:

- the server listens only on this PC's local addresses (10.x, 172.16-31.x, 192.168.x, link-local, loopback), never on
  a public one, and answers only peers with such an address;
- the client refuses to connect to an address that is not local (it would send the screen there);
- one PC uses the model at a time (the engine keeps one conversation's cache); another PC that tries gets "in use by
  another PC right now". A PC that goes silent for ten minutes loses its place;
- the traffic is plain HTTP on the network, with no password: the video of the screen is not encrypted. Use it on a
  network you trust.

The firewall is not touched, and the program never opens a port in it. Many Linux PCs have one on (`ufw status`
shows it), and then the client's Connect says nothing answered even though the server runs: on the server PC, allow the port
(TCP 18766, or the one of `--port`) from the local network only, for example
`sudo ufw allow from 192.168.1.0/24 to any port 18766 proto tcp` (use your network's range). The server listens on the PC's
local addresses only and leaves out Docker and other virtual networks.
The wire format is small: `GET /autumn/info` (who and what model), `POST /autumn/connect`, `POST /autumn/release`, and
every other request (`/v1/chat/completions`, `/health`, `/v1/models`) is passed to Strata (or autumn-engine) unchanged.

## Installing and updating the backend

The Backend (Strata) row at the bottom of Settings does what a first-time user would otherwise do by hand:

| State shown | Button | What it does |
| --- | --- | --- |
| not installed | **Install** | downloads strata-autumn-edition from GitHub into the Autumn Air folder (about 230 MB, `git clone`), makes a Python environment for it (`terminal/.venv`, the pinned packages plus cmake and ninja), compiles the engine and the video reader for the graphics cards in this PC (CUDA, `nvidia-smi` names the architecture) |
| not built yet | **Build it** | the folder is there (or an install or update was stopped half way): runs the missing compile steps again |
| installed, `ecc1fdc, 2026-12-18` | **Check for updates** | asks GitHub (`git fetch`) whether the branch has new commits |
| N new changes available | **Update** | `git merge --ff-only`, then the same steps as Install: only what changed is compiled again, so it takes seconds to minutes |
| installing / updating | **Stop installing** | stops it, compilers included; the Settings row shows the step ("3 of 4: compiling the engine"), a progress bar, the time and the last line of output |
| did not work | **Try again** | the reason is written under the row (a missing tool, no network, a compile error); the full output is in `logs/strata-setup.log` |

What it needs from the system: Linux, `git`, the CUDA toolkit (`nvcc`; found on the PATH, in `CUDA_HOME`, `/usr/local/cuda` or
`/opt/cuda`), a C++ compiler and Python 3.10 or newer with venv. It says which of them is missing; it never runs
`sudo`. An install takes about 5 minutes on a 16-thread PC (the compile uses half the threads at low priority) and up to
half an hour on a small one. The program also asks GitHub once when it starts (quietly: no message when the PC is
offline), so Settings already shows "new changes available" when you open it.

Update only goes ahead on a copy that has nothing of its own: it refuses when files are changed and not committed, or
when the copy has commits GitHub does not have, and says so. A copy you set yourself in "strata-autumn-edition folder"
is updated the same way if it is a git checkout. While an install or update runs, Start is refused with a message, and
closing Autumn Air stops it. Other systems than Linux: build by hand as the README of strata-autumn-edition says and set
its folder.

## How it works

Every step the program takes the video frames since the last step (**the same size as the screen**, 1920x1080
on a 1080p screen; Settings > Video size can scale it down; screenshots mode sends the screen's own size too; frames are thinned to a token budget of six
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

### The companion is not in the model's pictures

You see the companion at the top of your screen; the model gets the screen without it, with what is behind it in its
place (video and screenshots mode). The agent's own cursor, its text boxes, drawings and highlights stay in the picture.

| desktop | the companion in the model's pictures |
| --- | --- |
| KDE Plasma 6.6 and newer | left out |
| older Plasma | still there (KWin cannot leave a window out); the log says so |
| sway, Hyprland and other compositors with wlr-screencopy | still there; the log says so |
| Windows, macOS | the program does not capture the screen there yet; the system can leave the companion's window out |

On Plasma (`crates/air-desktop/src/wayland/kwin.rs`) the companion is a window of its own beside the full-screen one with the
cursor and the drawings. KWin draws a shared screen separately from the monitor and skips windows marked `excludeFromCapture`. A
program cannot mark its own window, so Autumn Air gives KWin a small script over D-Bus that does. The frames keep their
size, their rate and their way through the graphics card, and KWin draws one window less in them; starting a capture takes
5 to 40 ms longer (0.7 s when another program's script has the number KWin gives ours).

- The mark counts for **every** screenshot and recording on the PC. While the agent runs, the companion (and its panel) is also
  missing from your own; it is back after Stop.
- The model can now see, and click, what is behind the companion. While the agent presses, drags or scrolls there, the companion
  lets the click through; your own clicks reach it at any other time.
- wlroots compositors have no way to leave a window out, and Hyprland and niri can only paint it black. A black box, or a guess
  at what is behind, would tell the model something untrue about your screen, so there the picture stays as the screen is.

`cargo run --release -p air-desktop --example companioncheck -- TOKEN_FILE` checks all this on real frames of the desktop it is
started on.

### The video is made and read on the GPU

From the screen to the model's patch embeddings the pixels stay on the graphics card; the processor only moves
compressed bytes.

1. **Autumn Air** (`crates/air-desktop/src/gpujpeg.rs`, Vulkan through wgpu, so it is the same on NVIDIA, AMD and
   Intel): the captured frame goes to the card as it is. Compute shaders average the pixels into the target size (a
   no-op at the screen's own size), convert to Y'CbCr (4:4:4), run the 8x8 DCT and the quantisation, and do the Huffman
   coding in parallel (one invocation per restart interval; the pieces are then joined with the RSTn markers). The
   processor writes the JPEG headers and reads the finished picture back: 1920x1080 takes about 1.5 ms (the CPU
   encoder: 36 ms). Pictures are larger than the CPU encoder's (4:4:4 and the restart markers: 65 KB against 37 KB
   for a desktop) and a little closer to the original (PSNR 56 dB against 52 dB on the test desktop).
2. **strata-vision** (the picture reader of strata-autumn-edition, `terminal/tools/vision/own`): the JPEG is
   decoded by nvJPEG on the GPU (`gpu_jpeg.cu`; the GPU Huffman backend), and the patch matrix of the vision tower is
   built from the decoded pixels by a kernel (`k_patchify_rgb8`), so the frame never visits the host. The result is
   the same embeddings as the CPU preparation to within the decoders' rounding (cosine similarity 0.99999 per token).
   Frames whose size needs resizing (not a multiple of 32) and builds without nvJPEG use the CPU path as before. The
   reader also sleeps while the card works (`cudaDeviceScheduleBlockingSync`) instead of spinning a core.

With no usable GPU (no Vulkan driver, or only a software device such as llvmpipe), with **Settings > Make the video on
the GPU** off (`[video] gpu = false`), or when a frame cannot be made on the card (a picture too noisy for the
buffers), the CPU makes that frame the way it did before. The log says which: `video frames are made on the GPU: <card>`
or `video frames are made on the CPU: <why>`. Windows (DX12) and macOS (Metal) use the same shaders through wgpu but are
untested.

What still uses the processor: the compositor's copy of the screen into shared memory, one upload of the frame, the
base64/JSON/HTTP hop to the backend, and the strata-vision host thread that issues the vision tower's kernel launches
(about a fifth of a core at one frame pair per step).

Speech: the microphone is read at 16 kHz mono, an energy detector with hysteresis finds the start and end of
an utterance, Whisper (CPU) turns it into text, and the text arrives with the second the speech started and
ended. While you are speaking the agent is told so and waits for you to finish.

The agent acts with these tools (coordinates 0 to 1000 across and down the screen; every call takes
`delay_ms`, a pause before it):

| tool | what it does |
| --- | --- |
| `wait` | nothing to do; sleeps, and is cut short when you speak or type |
| `click` | a left or right click; with `count` 2 a double click |
| `click_hold` | press and hold for some milliseconds |
| `drag` | press, move through several points taking a given time for each, release |
| `scroll` | turns the mouse wheel over a place, up, down, left or right, some steps (default 3, about 10 is a page) |
| `highlight` | puts a box around each thing it was asked to show, given by the middle and the size; the boxes are a drawing with a name, so `draw_clear` removes them |
| `draw` | a stroke with a colour and thickness, in a **named drawing**; `draw_erase_stroke`, `draw_clear`, `draw_move` edit it |
| `screenshot` | the cursor goes to the first corner, then the second, a translucent rectangle is drawn, and the picture is saved in `screenshots/` (the overlay hides for a moment so the picture is of your desktop only) |
| `text_write`, `text_move`, `text_clear` | named text boxes written letter by letter, with a quill; the way the agent talks to you |
| `type_text` | types into whatever has the keyboard focus (optionally presses Enter) |
| `key` | a key or a combination (`ctrl+t`, `alt+left`, `escape`, `pagedown`), once or several times |
| `switch_monitor` | only with two or more monitors: go and work on another one, by name, number or "next" (see below) |

What the agent has drawn and written stays in its context (a list of drawings and text boxes is part of
every step). Without a request from you in the last ten minutes the agent may not click, drag or type; it can
only wait, write, draw and take screenshots. A click, drag or scroll far outside 0 to 1000 (pixels, or a number that went
wrong) is not done: the agent is told so and can try again.

On sway-like compositors and KDE Plasma `scroll` and `key` act without the user's keyboard. On Plasma `scroll` moves the
user's pointer to the place, because KWin gives the wheel to the window under the pointer.

### Trying a model on tasks

`autumn-air --check FILE` measures how well a model does its job without touching the desktop. Each line of the file is
one step: a picture of a screen, what the user says, and what a good answer does.

```json
{"image": "desk.png", "say": "open the terminal", "expect": [{"tool": "click", "box": [12, 960, 40, 1000]}], "group": "kde"}
```

The step is put together by the same code as a real one (prompt, tools, video frames, request), answered by the same
backend and read by the same parser, so the result is what the program would have done. `box` is where a click counts as
right (left, top, right, bottom in 0 to 1000). `boxes` is for `highlight` (every box has to overlap its thing by half),
`to` for the end of a `drag`; `button`, `count` and any other argument have to be the same. `mode` (`video` or
`screenshots`), `pairs` (pairs of frames), `voice`, `cursor` and `history` describe the step. `--out FILE` keeps every
answer. The table at the end has a line for each `group`.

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
| the companion left out of the model's pictures | not possible | yes (Plasma 6.6 and newer) | no overlay | not wired in | not wired in |
| the agent's own pointer | moves the one pointer of the seat (virtual pointer) | separate touch device (right click = long press) | not available | prototype | prototype |
| typing | virtual keyboard | fake input keyboard | not available | prototype | prototype |

Typing uses the keyboard layout from `XKB_DEFAULT_LAYOUT`, `AUTUMN_AIR_LAYOUT` or KDE's `kxkbrc` (default `us`).
