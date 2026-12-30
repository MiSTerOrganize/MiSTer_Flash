#!/bin/sh
# Put the Shockwave engine in /opt/shockwave, which is where Cargo.toml takes it
# from: dirplayer (github.com/igorlira/dirplayer-rs, GPL-3.0) at a pinned commit,
# with shockwave/engine.patch and the files of shockwave/src. It is made for web
# browsers; those run it without one, on the CPU. crates.patch does the same to
# the four libraries it needs that expect a browser. Run again after a change.
# usage: shockwave.sh [a local dirplayer repository to fetch from]
set -e
REV=68376fbb4494a6bbad4c70081ecdcb99814a74c9
FROM="${1:-https://github.com/igorlira/dirplayer-rs}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
D=/opt/shockwave
KEEP=/opt/shockwave_from
NEW=/tmp/shockwave_new

mkdir -p $KEEP $D
if [ "$(cat $KEEP/rev 2>/dev/null)" != $REV ]; then
    rm -rf $KEEP/*
    git init -q $KEEP/git
    cd $KEEP/git
    git config core.sparseCheckout true
    printf '/LICENSE\n/vm-rust/\n!/vm-rust/tests/\n!/vm-rust/tools/\n/xtra-sdk/\n/public/charmap-system.png\n' > .git/info/sparse-checkout
    for try in 1 2 3; do git fetch -q --depth 1 --filter=blob:none "$FROM" $REV && break; sleep 5; done
    git checkout -q -f FETCH_HEAD
    [ "$(git rev-parse HEAD)" = $REV ]
    mkdir $KEEP/crates
    cd $KEEP/crates
    while read -r name version sum; do
        for try in 1 2 3; do
            curl -sSfL "https://static.crates.io/crates/$name/$name-$version.crate" -o $name.crate && break; sleep 5
        done
        echo "$sum  $name.crate" | sha256sum -c --quiet
        tar xzf $name.crate
        rm $name.crate
    done <<END
wasm-bindgen 0.2.108 64024a30ec1e37399cf85a7ffefebdb72205ca1c972291c51512360d90bd8566
wasm-bindgen-macro-support 0.2.108 5256bae2d58f54820e6490f9839c49780dff84c65aeab9e772f15d5f0e913a55
js-sys 0.3.85 8c942ebf8e95485ca0d52d97da7c5a2c387d0e7f0ba4c35e93bfcaee045955b3
binary_rw 4.1.0 61c448b21d82244ebe70b1e7595e3c3d709ec5400b859bc44329492e18d6a718
END
    find $KEEP/crates $KEEP/git -path $KEEP/git/.git -prune -o -type f \
        \( -name '*.rs' -o -name '*.toml' -o -name '*.pest' -o -name '*.c' \) -exec sed -i 's/\r$//' {} +
    echo $REV > $KEEP/rev
fi

rm -rf $NEW
mkdir $NEW
cp -r $KEEP/git/LICENSE $KEEP/git/vm-rust $KEEP/git/xtra-sdk $KEEP/git/public $KEEP/crates $NEW/
rm -f $NEW/vm-rust/Cargo.lock
cd $NEW
tr -d '\r' < "$HERE/shockwave/engine.patch" | GIT_CEILING_DIRECTORIES=/tmp git apply --whitespace=nowarn -
cd crates
tr -d '\r' < "$HERE/shockwave/crates.patch" | GIT_CEILING_DIRECTORIES=/tmp git apply --whitespace=nowarn -
cd ..
cp -r "$HERE/shockwave/src" vm-rust/
sed -i "s#@FLASH@#$HERE#" vm-rust/Cargo.toml
# A file that did not change keeps its time, so it is not built again.
find . -type f | while read -r f; do
    cmp -s "$f" "$D/$f" || { mkdir -p "$D/$(dirname "$f")"; cp "$f" "$D/$f"; }
done
(cd $D && find . -type f) | while read -r f; do [ -e "$f" ] || rm "$D/$f"; done
rm -rf $NEW
echo "Shockwave engine $REV"
