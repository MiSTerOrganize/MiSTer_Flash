// Runs the MiSTer SNES core's own PPU beside snes_timing and compares the
// dot clock, sync and picture-enable outputs on every master clock, from the
// first dot on. ppu_mem.vhd stands in for the PPU's memories.
`timescale 1ns/1ps
module tb_timing;

reg clk = 0;
always #23.28 clk = ~clk;

reg rst_n = 0;
wire dotclk, hsync, vsync, hde, vde, field;
SPPU ppu
(
	.RST_N(rst_n), .CLK(clk), .ENABLE(1'b1),
	.PA(8'h00), .PARD_N(1'b1), .PAWR_N(1'b1), .DI(8'h00), .SYSCLK_CE(1'b0),
	.VRAM_DAI(8'h00), .VRAM_DBI(8'h00), .EXTLATCH(1'b0), .PAL(1'b0), .BLEND(1'b0),
	.DOTCLK(dotclk), .HSYNC(hsync), .VSYNC(vsync), .HDE(hde), .VDE(vde),
	.FIELD_OUT(field), .BG_EN(5'h1F), .SS_A(8'h00)
);

wire dotclk2, hsync2, vsync2, hde2, vde2, field2;
snes_timing dut
(
	.clk(clk), .hpos(3'sd0), .vpos(3'sd0),
	.dotclk(dotclk2), .hsync(hsync2), .vsync(vsync2), .hde(hde2), .vde(vde2), .field(field2)
);

// The PPU leaves VSYNC undefined until its first pulse.
wire vs_known = vsync === 1'bx ? vsync2 : vsync;

integer n = 0, bad = 0, frames = 0, last = 0, lines = 0;
reg old_v = 0, old_h = 0;
always @(negedge clk) begin
	n <= n + 1;
	if (n > 1368 && {dotclk, hsync, vs_known, hde, vde, field} !== {dotclk2, hsync2, vsync2, hde2, vde2, field2}) begin
		bad <= bad + 1;
		if (bad < 10) $display("clock %0d: PPU %b, ours %b", n, {dotclk, hsync, vsync, hde, vde, field}, {dotclk2, hsync2, vsync2, hde2, vde2, field2});
	end
	old_v <= vsync2;
	old_h <= hsync2;
	if (hsync2 & ~old_h) lines <= lines + 1;
	if (vsync2 & ~old_v) begin
		frames <= frames + 1;
		$display("frame %0d: %0d clocks, %0d lines", frames, n - last, lines + 1);
		last <= n; lines <= 0;
	end
	if (frames == 4) begin
		$display("RESULT %s: %0d clocks compared, %0d different", bad ? "FAIL" : "PASS", n - 1368, bad);
		$finish;
	end
end

initial #10 rst_n = 1;

endmodule
