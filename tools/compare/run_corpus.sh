#!/bin/sh
# Render every frame of every job in <corpus>/jobs.txt with swf2png into
# <out_dir>/<test>/frame_NNNN.png, so each reference can be matched to the
# frame its trigger names.
# usage: run_corpus.sh <swf2png binary> <corpus_dir> <out_dir>
BIN="$1"; CORPUS="$2"; OUT="$3"
mkdir -p "$OUT"
while read -r name w h frames; do
    [ -n "$name" ] || continue
    rm -rf "$OUT/$name"
    "$BIN" "$CORPUS/$name/test.swf" "$OUT/$name" "$frames" 1 \
        --out "${w}x${h}" --logical "${w}x${h}" > "$OUT/$name.log" 2>&1
    rc=$?
    printf '%s rc=%s %s\n' "$name" "$rc" "$(tail -1 "$OUT/$name.log")"
done < "$CORPUS/jobs.txt"
