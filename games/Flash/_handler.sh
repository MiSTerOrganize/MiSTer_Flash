#!/bin/sh
# Flash core launcher. Master_Daemon runs this when the Flash core is loaded,
# and again each time the player program ends (reset, new movie, quit).

GAMEDIR="/media/fat/games/Flash"
LOGDIR="/media/fat/logs/Flash"
REPLAYS="/media/fat/replays/Flash"

cd "$GAMEDIR" || exit 1

# Every folder the core uses, every time: nothing else makes them.
mkdir -p "$GAMEDIR/Games" "$GAMEDIR/Animations" "$REPLAYS" "$LOGDIR" \
         /media/fat/saves/Flash /media/fat/config/Flash

# The markers below are left by the player just before it ends. Without one
# this is a fresh start (core loaded, power on), so a request to record or play
# left over from before is stale.
if [ ! -f /tmp/flash_reset_marker ]; then
    rm -f /tmp/flash_recmode /tmp/flash_recslot /tmp/flash_recwarn 2>/dev/null
fi

# Keep the picked movie after a reset or a new pick; otherwise forget it, or the
# last movie would start by itself the next time the core is loaded.
if [ -f /tmp/flash_reset_marker ] || [ -f /tmp/flash_hotswap_marker ]; then
    rm -f /tmp/flash_reset_marker /tmp/flash_hotswap_marker 2>/dev/null
else
    rm -f /media/fat/config/Flash.s0 2>/dev/null
fi

echo 3 > /proc/sys/vm/drop_caches 2>/dev/null

# Give a core that has just been loaded a moment.
sleep 1

# Right before the program that writes the new log, so a launch that is cut
# short does not leave us without one.
mv -f "$LOGDIR/flash.log" "$LOGDIR/flash.prev.log" 2>/dev/null

exec taskset 0x03 ./Flash > "$LOGDIR/flash.log" 2>&1
