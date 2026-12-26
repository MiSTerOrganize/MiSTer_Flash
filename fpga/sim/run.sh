#!/bin/sh
# Runs the FPGA simulations in ModelSim. usage: fpga/sim/run.sh WORK_DIR [SNES_MiSTer clone]
# With the SNES clone it also compares the timing with the real SNES PPU.
set -e
FPGA=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null || pwd)
SNES=$2
mkdir -p "$1"; cd "$1"
echo '`define BUILD_DATE "sim"' > build_id.v

if [ -n "$SNES" ]; then
	rm -rf t; vlib t > /dev/null
	# The PPU's memories are left empty: slow to simulate, and the counters never read them.
	vcom -quiet -work t -2008 -just e "$SNES/rtl/bram.vhd" "$SNES/rtl/mlab.vhd"
	vcom -quiet -work t -2008 "$FPGA/sim/ppu_mem.vhd" "$SNES/rtl/PPU_PKG.vhd"
	vcom -quiet -work t -2008 "$SNES/rtl/PPU.vhd"
	vlog -quiet -work t -sv "$FPGA/rtl/snes_timing.sv" "$FPGA/sim/tb_timing.sv"
	vsim -c -quiet -lib t tb_timing -do "set StdArithNoWarnings 1; set NumericStdNoWarnings 1; run -all; quit" > timing.log 2>&1 &
fi

# DDR3 as quick, ordinary and very slow.
for c in 2:0 25:20 120:60; do
	l=${c%:*}; b=${c#*:}
	rm -rf c$l; vlib c$l > /dev/null
	vlog -quiet -work c$l -sv +define+LAT=$l +define+BSY=$b "+incdir+$FPGA" +incdir+. \
		"$FPGA/sys/video_freak.sv" "$FPGA/sys/math.sv" \
		"$FPGA/rtl/snes_timing.sv" "$FPGA/rtl/snes_audio_clock.sv" "$FPGA/rtl/flash_ddr.sv" \
		"$FPGA/rtl/replay_slot_ui.sv" "$FPGA/Flash.sv" "$FPGA/sim/tb_core.sv"
	vsim -c -quiet -lib c$l -L altera_mf_ver tb_core -do "run -all; quit" > core$l.log 2>&1 &
done
wait
grep -h "RESULT" *.log || true
[ "$(cat *.log | grep -c 'RESULT PASS')" = "$([ -n "$SNES" ] && echo 4 || echo 3)" ]
