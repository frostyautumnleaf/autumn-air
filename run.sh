#!/usr/bin/env bash
# Starts Autumn Air. The first run builds it (a few minutes); after that it only rebuilds what changed.
#
#   ./run.sh                  the companion in the middle of the screen: Start, Settings, Quit
#   ./run.sh --auto-start     start the inference backend right away
#   ./run.sh --help           every option; they are all passed on to the program
#
# strata-autumn-edition (the backend) is found through, in this order: [strata] root in the settings,
# $STRATA_ROOT, a folder called strata-autumn-edition (or Strata-Laminated) next to this one,
# the strata-autumn-edition folder inside the Autumn Air folder (what Settings > Install makes), ~/strata-autumn-edition,
# ~/.local/share/strata-autumn-edition. Settings can also install and update it.
set -eu

cd "$(dirname "$(readlink -f "$0")")"

if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        PATH="$HOME/.cargo/bin:$PATH"
    else
        echo "run.sh: Rust is needed to build Autumn Air and cargo was not found." >&2
        echo "        Install it from https://rustup.rs and run this again." >&2
        exit 1
    fi
fi

# a strata-autumn-edition checkout next to this one (or one level up) is used without any setting
if [ -z "${STRATA_ROOT:-}" ]; then
    for d in ../strata-autumn-edition ../../strata-autumn-edition ../Strata-Laminated ../../Strata-Laminated; do
        if [ -x "$d/terminal/bin/strata" ]; then
            STRATA_ROOT="$(cd "$d" && pwd)"
            export STRATA_ROOT
            break
        fi
    done
fi

bin="${CARGO_TARGET_DIR:-target}/release/autumn-air"
if [ ! -x "$bin" ]; then
    echo "run.sh: building Autumn Air for the first time, this takes a few minutes..." >&2
else
    # cargo says what it is doing (compiling what changed; "Blocking waiting for file lock" when another cargo,
    # an editor's rust-analyzer for example, holds this folder): a silent build looks like a hang
    echo "run.sh: checking for changes (a rebuild after an update takes under a minute)..." >&2
fi
cargo build --release -p autumn-air

exec "$bin" "$@"
