#!/bin/sh
# Run Ruffle's image tests with the tiny-skia renderer, one process per CPU
# core, and list the results. Run inside the PC image from the repo root.
# usage: run.sh [work_dir=/target] [name filter, e.g. blend_modes]
# Results: <work>/reftest.txt, images: <work>/ref_images. The tests run on a
# copy, since the framework writes difference images beside each test.
export W="${1:-/target}"
FILTER="${2:-.}"
RUFFLE=$(ls -d "$CARGO_HOME"/git/checkouts/ruffle-*/35881ef | head -1)
cargo build --release --locked -p reftest -j6 || exit 1
export T="$W/ruffle_tests"
if [ ! -f "$T/.copied" ]; then
    mkdir -p "$T" && cp -r "$RUFFLE/tests/tests/swfs/." "$T/" && touch "$T/.copied" || exit 1
fi
mkdir -p "$W/ref_images"
OUT="$W/reftest.txt"
[ "$FILTER" = . ] || OUT="$W/reftest_part.txt"
cd "$T" || exit 1
find . -name '*.expected.png' | sed 's|^\./||; s|/[^/]*$||' | sort -u | grep -E "$FILTER" |
    xargs -P "$(nproc)" -I{} sh -c '
        n=$(echo "{}" | sed "s|/|__|g")
        r=$(timeout 180 "$W/release/reftest" "$T/{}" "$n" "$W/ref_images" 2>"$W/ref_images/$n.log" | grep -aE "	(PASS|FAIL|SKIP)	")
        [ -n "$r" ] && printf "%s\n" "$r" || printf "%s\tFAIL\tcrashed or timed out: %s\n" "$n" "$(tail -c 140 "$W/ref_images/$n.log" | tr "\n\t" "  ")"
    ' | sort > "$OUT"
grep -c "	PASS	" "$OUT" | sed "s/$/ pass/"
grep -c "	FAIL	" "$OUT" | sed "s/$/ fail/"
grep -c "	SKIP	" "$OUT" | sed "s/$/ skipped/"
