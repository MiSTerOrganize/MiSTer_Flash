#!/bin/sh
# Build swf2png, render every Ruffle reference test and score it.
# Run inside the PC image (tools/docker/Dockerfile.pc) from the repo root.
# usage: run_all.sh [work_dir=/target]
W="${1:-/target}"
RUFFLE=$(ls -d "$CARGO_HOME"/git/checkouts/ruffle-*/35881ef | head -1)
dpkg -s python3-pil >/dev/null 2>&1 || { apt-get update -qq; apt-get install -y -qq python3-pil >/dev/null 2>&1; }
cargo build --release --locked -p swf2png -j6 || exit 1
if [ ! -f "$W/corpus/jobs.txt" ]; then
    mkdir -p "$W/corpus"
    python3 tools/compare/compare.py harvest "$RUFFLE/tests/tests/swfs" "$W/corpus" || exit 1
    python3 tools/compare/compare.py jobs "$W/corpus" || exit 1
fi
sh tools/compare/run_corpus.sh "$W/release/swf2png" "$W/corpus" "$W/renders"
python3 tools/compare/compare.py score "$W/corpus" "$W/renders" > "$W/score.txt"
tail -1 "$W/score.txt"
