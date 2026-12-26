#!/bin/sh
# Show where the time went, from a --profile file and the unstripped binary.
# Groups by the innermost function, then by the outermost one it is inlined into.
# usage: symbolize.sh <unstripped binary> <profile file> [addr2line program]
A2L="${3:-arm-linux-gnueabihf-addr2line}"
awk '$2 != "0" {print "0x" $2}' "$2" > /tmp/prof.addr
"$A2L" -e "$1" -a -i -f -C -s < /tmp/prof.addr > /tmp/prof.sym
awk -v prof="$2" '
    BEGIN { while ((getline line < prof) > 0) { split(line, p, " "); if (p[2] == "0") lib += p[1]; else cnt["" p[2]] = p[1]; total += p[1] } }
    function done() { if (first != "") { inner[first] += n; outer[last] += n } }
    /^0x/ { done(); a = $1; sub(/^0x0*/, "", a); n = cnt[a]; first = ""; k = 0; next }
    { k++; if (k % 2 == 1) { gsub(/<[^<>]*>/, ""); if (first == "") first = $0; last = $0 } }
    END {
        done()
        printf "samples %d, in libraries (memcpy, malloc...) %.1f%%\n", total, 100 * lib / total
        for (f in outer) printf "O %5.1f%% %s\n", 100 * outer[f] / total, f
        for (f in inner) printf "I %5.1f%% %s\n", 100 * inner[f] / total, f
    }' /tmp/prof.sym | sort -k1,1 -k2,2 -rn > /tmp/prof.out
grep '^samples' /tmp/prof.out
echo "By function:"; grep '^O' /tmp/prof.out | head -22
echo "By innermost inlined function:"; grep '^I' /tmp/prof.out | head -14
