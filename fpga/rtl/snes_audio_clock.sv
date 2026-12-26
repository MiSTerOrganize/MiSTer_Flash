//============================================================================
//  When the SNES sound chip puts out a sample: the master clock divided down
//  to the chip's 4.10496 MHz clock (CEGen in SNES_MiSTer rtl/DSP.vhd), and one
//  sample every 128 of those, 32,070 a second. "Typical" is the round
//  4.096 MHz / 32,000 Hz the SNES core also offers.
//
//  Copyright (C) 2026 MiSTer Organize. GPL-3.0
//============================================================================

module snes_audio_clock
(
	input      clk,
	input      typical,
	output reg snd_rdy = 0
);

localparam [25:0] MCLK = 26'd21477270;
wire       [25:0] aclk = typical ? 26'd4096000 : 26'd4104960;

reg [25:0] sum = 0;
reg  [6:0] div = 0;
wire       ce = sum >= MCLK - aclk;

always @(posedge clk) begin
	sum     <= ce ? sum - (MCLK - aclk) : sum + aclk;
	snd_rdy <= 0;
	if (ce) begin
		div <= div + 1'd1;
		if (&div) snd_rdy <= 1;
	end
end

endmodule
