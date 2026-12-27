#!/bin/sh
# Run Ruffle's own script tests (what a movie traces against what Flash Player
# traced), to check patches/*.patch. Compare the list with one made without a
# patch. Needs run.sh once before, which copies the tests.
# usage: scripts.sh <reftest program> <result file> [work_dir=/target] [folders]
export PROG="$1" T="${3:-/target}/ruffle_tests" IMAGES=/tmp/script_images
mkdir -p "$IMAGES"
cd "$T" || exit 1
find ${4:-avm1 avm2 from_gnash from_shumway mixed_avm import_assets fonts} -name test.toml | sed 's|/test.toml$||' | sort |
    xargs -P "$(nproc)" -I{} sh -c '
        n=$(echo "{}" | sed "s|/|__|g")
        r=$(timeout 60 "$PROG" "$T/{}" "$n" "$IMAGES" 2>/dev/null | grep -aE "	(PASS|FAIL|SKIP)	")
        [ -n "$r" ] && printf "%s\n" "$r" || printf "%s\tFAIL\tcrashed or timed out\n" "$n"
    ' | sort > "$2"
for k in PASS FAIL SKIP; do echo "$(grep -ac "	$k	" "$2") $k"; done | tr '\n' ' '
echo
