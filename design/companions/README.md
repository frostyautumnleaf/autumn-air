# Autumn Air companions

Two designs for an AI companion that floats on top of the desktop. Each one is a single hand-drawn SVG with its
animation inside it (CSS, no scripts, no raster images), on a transparent 240 x 240 canvas.

| Name | Role | Idea |
|---|---|---|
| Drift | Dusk cloud | A sunset cloud that lets dandelion seeds go when it has something to say |
| Mistral | Voice orb | The quiet, faceless option: a glass orb of drifting color ringed by leaves |

## Look at them

Open `companions.html` in a browser. It shows both companions in every state, plus a "desktop" with both floating over
busy windows (hover one to make it listen, click it to make it speak). It loads two Google Fonts and falls back to system
fonts offline.

`svg/01-drift.svg` and `svg/02-mistral.svg` are the standalone files. Opened directly or used as an `<img>`, they play
the idle loop.

## States

Both answer to the same four states, so one can replace the other without changing the code that drives it:
`idle`, `listening`, `thinking`, `speaking`.

| | idle | listening | thinking | speaking |
|---|---|---|---|---|
| Drift | The puffs breathe and a seed lifts off now and then | No seeds drift off; the cloud leans toward you | Thought bubbles rise from the top | Seeds stream away on each phrase |
| Mistral | Colors turn slowly inside the glass; the leaf ring circles | The orb swells and ripples spread outward | Colors churn and the leaf ring spins | The whole orb pulses with the voice |

The state is the `data-state` attribute on the element that carries the class `av-<id>` (for example `av-drift`). In the
standalone files that is the `<svg>` element itself. An `<img>` cannot change state, so to switch states put the SVG in
the page inline:

```html
<div class="av-drift" data-state="listening"> ...contents of svg/01-drift.svg... </div>
```

Parts a drawing may provide, all optional, all styled by the same rules in `src/core.py`:
`.fl` float, `.lk` lean (listening), `.hl` halo, `.ey` eyes, `.bl` blink, `.sm` smile, `.vo` open mouth (speaking),
`.th` thinking dots, `.or` orbiting group, `.sh` shadow. Each companion adds its own parts in `src/avatars.py`.

`prefers-reduced-motion: reduce` stops every animation.

## Palette

Cream `#FFF4DC`, amber `#EDA03A`, pumpkin `#E0792C`, russet `#C2512A`, maple `#A13224`, burgundy `#6B1F2B`,
moss `#78853C`, bark `#5B3A26`, dusk `#5E7385`, ink `#2E1D17`.

## Changing them

The drawings, text and per-state notes are in `src/avatars.py`; shared animation rules and helpers are in
`src/core.py`. Rebuild the standalone files and the gallery from this folder:

```bash
python3 src/build.py
```

## Not done yet

- Not tried inside a real transparent, always-on-top window, and the CPU or GPU cost of the animated SVGs is not measured.
- Designed to read at about 96 to 250 px. Smaller than that the faces lose detail.
- "Speaking" is a state, not a level: the mouth and orb move on a fixed rhythm, not with the loudness of the voice.
