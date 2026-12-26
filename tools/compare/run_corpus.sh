#!/bin/sh
# Render every frame of every job in <corpus>/jobs.txt with swf2png into
# <out_dir>/<test>/frame_NNNN.png, so each reference can be matched to the
# frame its trigger names. Runs one job per CPU core.
# usage: run_corpus.sh <swf2png binary> <corpus_dir> <out_dir>
export BIN="$1" CORPUS="$2" OUT="$3"
mkdir -p "$OUT"
xargs -P "$(nproc)" -L 1 sh -c '
    rm -rf "$OUT/$0"
    timeout 60 "$BIN" "$CORPUS/$0/test.swf" "$OUT/$0" "$3" 1 \
        --out "${1}x$2" --logical "${1}x$2" --quality "$4" > "$OUT/$0.log" 2>&1
    rc=$?
    [ $rc = 0 ] || printf "%s rc=%s %s\n" "$0" "$rc" "$(tail -1 "$OUT/$0.log")"
' < "$CORPUS/jobs.txt"
exit 0
