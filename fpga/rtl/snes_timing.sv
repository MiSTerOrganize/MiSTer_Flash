//============================================================================
//  SNES picture timing (NTSC, 224 lines).
//
//  The dot clock and H/V counters of the MiSTer SNES core's PPU, in the same
//  form as MiSTer-devel/SNES_MiSTer rtl/PPU.vhd (Srg320), with the picture
//  fetching removed. sim/tb_timing.sv compares every output with the real
//  PPU on every clock.
//
//  hpos/vpos move the sync pulses only (the CRT position options); 0 is the
//  SNES core's own position. Line and frame lengths never change.
//
//  Copyright (C) 2018-2019 Srg320, (C) 2026 MiSTer Organize. GPL-3.0
//============================================================================

module snes_timing
(
	input             clk,          // 21.47727 MHz

	input signed [2:0] hpos,        // dots,  + moves the picture right
	input signed [2:0] vpos,        // lines, + moves the picture down

	output reg        dotclk = 0,   // high for the first half of a dot
	output reg        dot_ce = 0,   // last clock of a dot
	output reg  [8:0] h_cnt = 0,
	output reg  [8:0] v_cnt = 0,
	output reg        field = 0,
	output reg        hsync = 0,
	output reg        vsync = 0,
	output reg        hde = 0,
	output reg        vde = 0
);

localparam [8:0] LAST_DOT      = 9'd339;
localparam [8:0] LAST_LINE     = 9'd261;
localparam [8:0] LAST_VIS_LINE = 9'd224;
localparam [8:0] HSYNC_START   = 9'd296;
localparam [8:0] LINE_VSYNC    = 9'd236;

// Dots 323 and 327 are 6 clocks long, except on line 240 of every other
// frame, which is what keeps the colour carrier in step.
wire       short_line = (v_cnt == 9'd240) && field;
wire [2:0] cycles = (!short_line && (h_cnt == 9'd323 || h_cnt == 9'd327)) ? 3'd6 : 3'd4;
reg  [2:0] clk_cnt = 0;

always @(posedge clk) begin
	dot_ce  <= 0;
	clk_cnt <= clk_cnt + 1'd1;
	if (clk_cnt == 3'd1) dotclk <= 0;
	else if (clk_cnt == cycles - 1'd1) begin
		clk_cnt <= 0;
		dotclk  <= 1;
	end

	if (clk_cnt == cycles - 2'd2) dot_ce <= 1;
end

// Moving the picture right means an earlier sync.
wire [8:0] hs_start = HSYNC_START - {{6{hpos[2]}}, hpos};
wire [8:0] vs_line  = LINE_VSYNC  - {{6{vpos[2]}}, vpos};

always @(posedge clk) if (dot_ce) begin
	h_cnt <= h_cnt + 1'd1;
	if (h_cnt >= LAST_DOT) begin
		h_cnt <= 0;
		v_cnt <= v_cnt + 1'd1;
		if (v_cnt >= LAST_LINE) begin
			v_cnt <= 0;
			field <= ~field;
		end
	end

	if (h_cnt == 9'd19)  hde <= 1;
	if (h_cnt == 9'd275) hde <= 0;

	if (h_cnt == hs_start)          hsync <= 1;
	if (h_cnt == hs_start + 9'd23)  hsync <= 0;

	if (v_cnt == 9'd1)                 vde <= 1;
	if (v_cnt == LAST_VIS_LINE + 1'd1) vde <= 0;

	if (h_cnt == hs_start) begin
		if (v_cnt == vs_line)        vsync <= 1;
		if (v_cnt == vs_line + 2'd3) vsync <= 0;
	end
end

endmodule
