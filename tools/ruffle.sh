#!/bin/sh
# Put Ruffle in /opt/ruffle: the pinned commit plus patches/*.patch, which is
# where Cargo.toml takes it from. Run again after changing a patch.
# usage: ruffle.sh [a local Ruffle repository to fetch from]
set -e
REV=35881ef6ec73295f598d041e5e3f0678799e84d5
FROM="${1:-https://github.com/ruffle-rs/ruffle}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
D=/opt/ruffle
mkdir -p $D
cd $D
if [ "$(git rev-parse HEAD 2>/dev/null)" != $REV ]; then
    git init -q .
    # Everything but the test movies, which are most of its size.
    git config core.sparseCheckout true
    printf '/*\n!/tests/tests/\n!/web/\n' > .git/info/sparse-checkout
    for try in 1 2 3; do git fetch -q --depth 1 "$FROM" $REV && break; sleep 5; done
    git checkout -q -f FETCH_HEAD
fi
# Back to the commit, keeping the time of files a patch does not change.
rm -rf /tmp/ruffle_new
git worktree prune
git worktree add -q --detach /tmp/ruffle_new $REV
for p in "$HERE"/patches/*.patch; do
    tr -d '\r' < "$p" | git -C /tmp/ruffle_new apply --whitespace=nowarn -
done
git -C /tmp/ruffle_new add -A
{ git diff --name-only; git -C /tmp/ruffle_new diff --cached --name-only; } | sort -u | while read -r f; do
    cmp -s "/tmp/ruffle_new/$f" "$f" || cp "/tmp/ruffle_new/$f" "$f"
done
git worktree remove --force /tmp/ruffle_new
echo "Ruffle $REV with: $(cd "$HERE/patches" && ls ./*.patch | tr '\n' ' ')"
