// The whole core (Flash.sv) with a slow, busy DDR3 and a stand-in for the ARM.
// Checks the picture that leaves the core pixel by pixel, the sound samples,
// and every word the ARM reads.
`timescale 1ns/1ps

module pll(input refclk, input rst, output outclk_0, output reg outclk_1, output reg outclk_2, output locked,
           input [63:0] reconfig_to_pll, output [63:0] reconfig_from_pll);
	initial begin outclk_1 = 0; outclk_2 = 0; end
	always #11.64 outclk_1 = ~outclk_1;
	always @(posedge outclk_1) outclk_2 = ~outclk_2;
	assign locked = 1;
endmodule

module hps_io #(parameter CONF_STR = "")
(
	input clk_sys, inout [45:0] HPS_BUS, inout [35:0] EXT_BUS, inout [21:0] gamma_bus,
	output forced_scandoubler, output [1:0] buttons,
	output reg [127:0] status = 0, input [127:0] status_in, input status_set, input [15:0] status_menumask,
	output reg [31:0] joystick_0 = 0, joystick_1 = 0, joystick_2 = 0, joystick_3 = 0,
	output reg [15:0] joystick_l_analog_0 = 0, joystick_l_analog_1 = 0, joystick_r_analog_0 = 0, joystick_r_analog_1 = 0,
	output reg [10:0] ps2_key = 0, output reg [24:0] ps2_mouse = 0, output reg [15:0] ps2_mouse_ext = 0,
	output img_mounted, output [63:0] img_size,
	input [31:0] sd_lba[1], input sd_rd, input sd_wr, input [7:0] sd_buff_din[1]
);
	assign gamma_bus = 'Z;
	assign forced_scandoubler = 0;
	assign buttons = 0;
	always @(posedge clk_sys) if (status_set) status <= status_in;
endmodule

// The 15 kHz path of the framework's video_mixer.sv (gamma off), which ModelSim
// cannot compile: the pixel is taken on ce_pix, then registered once per pixel.
module video_mixer #(parameter LINE_LENGTH = 768, parameter HALF_DEPTH = 0, parameter GAMMA = 0)
(
	input CLK_VIDEO, output reg CE_PIXEL, input ce_pix, input scandoubler, input hq2x, inout [21:0] gamma_bus,
	input [7:0] R, input [7:0] G, input [7:0] B, input HSync, input VSync, input HBlank, input VBlank,
	input HDMI_FREEZE, output freeze_sync,
	output reg [7:0] VGA_R, output reg [7:0] VGA_G, output reg [7:0] VGA_B, output reg VGA_VS, output reg VGA_HS, output reg VGA_DE
);
	reg [27:0] in, gam, out;
	reg old_ce, old_hde;
	always @(posedge CLK_VIDEO) begin
		old_ce <= ce_pix;
		if (~old_ce & ce_pix) begin in <= {HSync, VSync, HBlank, VBlank, R, G, B}; gam <= in; end
		CE_PIXEL <= ce_pix;
		out <= gam;
		if (CE_PIXEL) begin
			{VGA_HS, VGA_VS} <= out[27:26];
			{VGA_R, VGA_G, VGA_B} <= out[23:0];
			old_hde <= ~out[25];
			if (old_hde != ~out[25]) VGA_DE <= ~out[24] & ~out[25];
		end
	end
endmodule

module tb_core;

reg reset = 1;
initial #2000 reset = 0;

wire        ddr_clk, ddr_rd, ddr_we, clk_vid, ce, hs, vs, de;
wire  [7:0] burst, r, g, b;
wire [28:0] a;
wire [63:0] din;
reg  [63:0] dout = 0;
reg         ready = 0, busy = 0;
wire [15:0] al, ar;

emu emu
(
	.CLK_50M(1'b0), .RESET(reset), .OSD_STATUS(1'b0),
	.HDMI_WIDTH(12'd1920), .HDMI_HEIGHT(12'd1080),
	.CLK_VIDEO(clk_vid), .CE_PIXEL(ce), .VGA_R(r), .VGA_G(g), .VGA_B(b),
	.VGA_HS(hs), .VGA_VS(vs), .VGA_DE(de), .AUDIO_L(al), .AUDIO_R(ar),
	.DDRAM_CLK(ddr_clk), .DDRAM_BUSY(busy), .DDRAM_BURSTCNT(burst), .DDRAM_ADDR(a),
	.DDRAM_DOUT(dout), .DDRAM_DOUT_READY(ready), .DDRAM_RD(ddr_rd), .DDRAM_DIN(din), .DDRAM_WE(ddr_we)
);

//------------------------------------------------------------------- DDR3
localparam LATENCY = `LAT;                     // clocks before the first word
localparam BUSY    = `BSY;                     // percent of clocks refused
reg [63:0] mem[0:'h4FFFF];
integer i, left = 0, wait_n = 0, bad = 0;
reg [28:0] ra;
initial for (i = 0; i < 'h50000; i = i + 1) mem[i] = 64'hDEADBEEFFFFFFFFF;   // rubbish from the last core

always @(posedge ddr_clk) begin
	busy  <= ($urandom_range(99) < BUSY);
	ready <= 0;
	if (!busy && !reset) begin
		if ((ddr_rd || ddr_we) && a[28:19] != 10'h0E8) begin bad = bad + 1; $display("access outside the core's memory: %h", a); end
		if (ddr_we) begin
			mem[a[18:0]] <= din;
			if (burst != 1) begin bad = bad + 1; $display("burst write"); end
		end
		if (ddr_rd) begin
			if (left) begin bad = bad + 1; $display("read while one is running"); end
			ra <= a; left <= burst; wait_n <= LATENCY;
		end
	end
	if (wait_n) wait_n <= wait_n - 1;
	else if (left && $urandom_range(3)) begin
		dout <= mem[ra[18:0]]; ready <= 1;
		ra <= ra + 1; left <= left - 1;
	end
end

//-------------------------------------------------------------------- ARM
function [23:0] colour(input integer f, x, y);
	colour = {8'(f * 37 + x), 8'(y + f), 8'(x / 2 + y * 3)};
endfunction

task draw(input integer f, bufn);
	integer x, y;
	for (y = 0; y < 224; y = y + 1) for (x = 0; x < 512; x = x + 2)
		mem['h20000 + bufn * 'h10000 + y * 256 + x / 2] = {8'hAA, colour(f, x + 1, y), 8'h55, colour(f, x, y)};
endtask

// Sound: sample n is n on the left and ~n on the right.
integer written = 0, n;
task sound(input integer count);
	integer k;
	for (k = 0; k < count; k = k + 1) begin
		n = (written + 1) & 16'hFFFF;
		if (written & 1) mem['h2000 + ((written % 4096) / 2)][63:32] = {~n[15:0], n[15:0]};
		else             mem['h2000 + ((written % 4096) / 2)][31:0]  = {~n[15:0], n[15:0]};
		written = written + 1;
	end
	mem[8] = written;
endtask

integer shown = -1;                            // frame that should be on screen
integer frame = 0, bufn = 0;
initial begin
	#1000000;
	if (mem[0] !== 0 || mem[8] !== 0 || mem[9] !== 0) begin bad = bad + 1; $display("words not cleared at start"); end
	sound(2000);
	for (frame = 1; frame <= 4; frame = frame + 1) begin
		@(posedge vs);
		bufn = frame % 3;
		draw(frame, bufn);
		mem[0] = {16'd0, 8'(frame), 5'd0, 3'(frame), 30'(frame), 2'(bufn)};
		sound(700);
		emu.hps_io.joystick_0 = 32'h100 + frame; emu.hps_io.joystick_1 = 32'h200; emu.hps_io.joystick_3 = 32'h400;
		emu.hps_io.joystick_l_analog_0 = 16'h1234; emu.hps_io.joystick_r_analog_1 = 16'h5678;
		// key down then up, mouse 5 right and 3 up
		@(posedge ddr_clk) emu.hps_io.ps2_key = {~emu.hps_io.ps2_key[10], 1'b1, 1'b1, 8'h75};
		@(posedge ddr_clk) emu.hps_io.ps2_key = {~emu.hps_io.ps2_key[10], 1'b0, 1'b1, 8'h75};
		@(posedge ddr_clk) emu.hps_io.ps2_mouse = {~emu.hps_io.ps2_mouse[24], 8'd3, 8'd5, 8'h01};
		@(negedge vs);
	end
end

//---------------------------------------------------------------- checks
// Each frame that leaves the core must be one whole drawn frame.
integer x = 0, y = 0, f_on = 0, frames = 0, pixels = 0, wrong = 0, xmax = 0;
reg old_de = 0, old_vs = 0;
always @(posedge clk_vid) if (ce) begin
	old_de <= de; old_vs <= vs;
	if (de) begin
		if (x == 0 && y == 0) begin
			f_on = 0;
			for (i = 1; i <= 4; i = i + 1) if ({b, g, r} === colour(i, 0, 0)) f_on = i;
			if ({b, g, r} !== 0 && !f_on) begin bad = bad + 1; $display("unknown picture %h", {b, g, r}); end
		end
		if ({b, g, r} !== (f_on ? colour(f_on, x, y) : 24'd0)) begin
			wrong = wrong + 1;
			if (wrong < 8) $display("picture %0d x %0d y %0d: %h, expected %h", f_on, x, y, {b, g, r}, colour(f_on, x, y));
		end
		pixels = pixels + 1;
		x = x + 1;
	end
	if (old_de && !de) begin
		if (x != 512) begin bad = bad + 1; $display("line %0d has %0d pixels", y, x); end
		x = 0; y = y + 1;
	end
	if (vs && !old_vs) begin
		if (frames && y != 224) begin bad = bad + 1; $display("%0d lines", y); end
		$display("frame out: picture %0d, %0d lines, %0d wrong pixels", f_on, y, wrong);
		if (frames > 1 && f_on != frames - 1) begin bad = bad + 1; $display("late: expected picture %0d", frames - 1); end
		y = 0; frames = frames + 1;
		if (frames == 6) finish_up;
	end
end

integer heard = 0, clicks = 0;
reg [15:0] old_al = 0;
always @(posedge ddr_clk) begin
	old_al <= al;
	if (al !== old_al) begin
		heard = heard + 1;
		if (al !== old_al + 16'd1 || ar !== ~al) begin clicks = clicks + 1; if (clicks < 5) $display("sound %h/%h after %h", al, ar, old_al); end
	end
end

task expect64(input [63:0] got, want, input [127:0] name);
	if (got !== want) begin bad = bad + 1; $display("%0s: %h, expected %h", name, got, want); end
endtask

real rate;
task finish_up;
	rate = 1.0e9 * heard / ($realtime - 1000000.0);
	expect64(mem[1][31:0], 32'h104, "JOY0");
	expect64(mem[2], 32'h200, "JOY1");
	expect64(mem[4], 32'h400, "JOY3");
	expect64(mem[5], 64'h5678000000001234, "ANALOG");
	expect64(mem[6], {21'd0, 3'b001, 8'd0, -16'sd12, 16'd20}, "MOUSE");
	expect64(mem[7][63:56], 1, "LAYOUT");
	expect64(mem[7][27:20], 8, "KEY COUNT");
	expect64(mem[7][17:16], 4 % 3, "BUFFER");
	for (i = 0; i < 8; i = i + 1) expect64(mem['h40 + i], {40'd0, 8'(i), 6'd0, !(i & 1), 1'b1, 8'h75}, "KEY");
	expect64(emu.status[3:1], 4, "REPLAY SLOT IN MENU");
	expect64(mem[9] - heard <= 64, 1, "AUDIO READ COUNT");
	$display("%0d pixels, %0d samples at %0.0f a second, %0d clicks", pixels, heard, rate, clicks);
	if (rate < 32000 || rate > 32140) begin bad = bad + 1; $display("wrong sample rate"); end
	$display("RESULT %s (latency %0d, busy %0d%%)", (bad || wrong || clicks) ? "FAIL" : "PASS", LATENCY, BUSY);
	$finish;
endtask

endmodule
