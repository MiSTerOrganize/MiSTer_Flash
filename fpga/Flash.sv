//============================================================================
//  Flash for MiSTer (hybrid core)
//
//  Ruffle plays the SWF on the ARM; this side gives the picture, sound and
//  controls the timing and output paths of the MiSTer SNES core. The clocks,
//  the ce_pix / video_mixer / video_freak chain and the audio rate are those
//  of MiSTer-devel/SNES_MiSTer SNES.sv, always in its 512-pixel (hires) mode.
//
//  Copyright (C) 2017-2019 Srg320, (C) 2018-2019 Sorgelig (SNES.sv parts)
//  Copyright (C) 2026 MiSTer Organize
//
//  This program is free software: you can redistribute it and/or modify it
//  under the terms of the GNU General Public License as published by the Free
//  Software Foundation, either version 3 of the License, or (at your option)
//  any later version.
//============================================================================

module emu
(
	`include "sys/emu_ports.vh"
);

assign ADC_BUS  = 'Z;
assign USER_OUT = '1;
assign {UART_RTS, UART_TXD, UART_DTR} = 0;
assign {SD_SCK, SD_MOSI, SD_CS} = 'Z;
assign {SDRAM_DQ, SDRAM_A, SDRAM_BA, SDRAM_CLK, SDRAM_CKE, SDRAM_DQML, SDRAM_DQMH, SDRAM_nWE, SDRAM_nCAS, SDRAM_nRAS, SDRAM_nCS} = 'Z;

assign VGA_F1        = 0;
assign VGA_SCALER    = 0;
assign VGA_DISABLE   = 0;
assign HDMI_FREEZE   = 0;
assign HDMI_BLACKOUT = 0;
assign HDMI_BOB_DEINT= 0;
assign LED_USER      = 0;
assign LED_DISK      = 0;
assign LED_POWER     = 0;
assign BUTTONS       = 0;

`include "build_id.v"
localparam CONF_STR = {
	"Flash;;",
	"SC0,SWFZIP,Load Flash;",
	"-;",
	"P1,Audio & Video;",
	"P1-;",
	"P1O[33:32],Aspect Ratio,Original,Full Screen,[ARC1],[ARC2];",
	"P1O[41:40],Scale,Normal,V-Integer,Narrower HV-Integer,Wider HV-Integer;",
	"P1O[36:34],Scandoubler Fx,None,HQ2x,CRT 25%,CRT 50%,CRT 75%;",
	"P1-;",
	"P1O[14:12],H Position (CRT),0,+1,+2,+3,-3,-2,-1;",
	"P1O[17:15],V Position (CRT),0,+1,+2,+3,-3,-2,-1;",
	"P1-;",
	"P1O[20:19],Stereo Mix,None,25%,50%,100%;",
	"P1O[30],Audio Clock,Real,Typical;",
	"O[7],Swap Joysticks,No,Yes;",
	"-;",
	"O[3:1],Replay Slot,1,2,3,4,5,6,7,8;",
	"T[9],Play Replay;",
	"-;",
	"R[0],Reset;",
	"J1,A,B,X,Y,L,R,Select,Pause;",
	"jn,A,B,X,Y,L,R,Select,Start;",
	"V,v",`BUILD_DATE
};

/////////////////////////////  CLOCKS  //////////////////////////////////

wire clk_sys, clock_locked;
pll pll
(
	.refclk(CLK_50M),
	.rst(0),
	.outclk_0(),
	.outclk_1(CLK_VIDEO),
	.outclk_2(clk_sys),
	.locked(clock_locked),
	.reconfig_to_pll(64'd0),
	.reconfig_from_pll()
);

/////////////////////////////  HPS  /////////////////////////////////////

wire [127:0] status;
wire   [1:0] buttons;
wire         forced_scandoubler;
wire  [21:0] gamma_bus;
wire  [31:0] joystick_0, joystick_1, joystick_2, joystick_3;
wire  [15:0] l_analog_0, l_analog_1, r_analog_0, r_analog_1;
wire  [10:0] ps2_key;
wire  [24:0] ps2_mouse;
wire  [15:0] ps2_mouse_ext;

wire         rs_play, rs_update, arm_valid;
wire   [2:0] rs_slot, arm_slot;
wire   [7:0] arm_seq;

// The ARM opens the picked file itself, from the path MiSTer leaves in
// config/Flash.s0, so no disk traffic goes through here.
hps_io #(.CONF_STR(CONF_STR)) hps_io
(
	.clk_sys(clk_sys),
	.HPS_BUS(HPS_BUS),
	.EXT_BUS(),
	.gamma_bus(gamma_bus),
	.forced_scandoubler(forced_scandoubler),
	.buttons(buttons),

	.status(status),
	.status_in({status[127:4], rs_slot, status[0]}),
	.status_set(rs_update),
	.status_menumask(16'd0),

	.joystick_0(joystick_0),
	.joystick_1(joystick_1),
	.joystick_2(joystick_2),
	.joystick_3(joystick_3),
	.joystick_l_analog_0(l_analog_0),
	.joystick_l_analog_1(l_analog_1),
	.joystick_r_analog_0(r_analog_0),
	.joystick_r_analog_1(r_analog_1),

	.ps2_key(ps2_key),
	.ps2_mouse(ps2_mouse),
	.ps2_mouse_ext(ps2_mouse_ext),

	.img_mounted(),
	.img_size(),
	.sd_lba('{32'd0}),
	.sd_rd(1'b0),
	.sd_wr(1'b0),
	.sd_buff_din('{8'd0})
);

replay_slot_ui replay_slot_ui
(
	.clk(clk_sys),
	.reset(RESET),
	.status_slot(status[3:1]),
	.OSD_play(status[9]),
	.arm_slot(arm_slot),
	.arm_seq(arm_seq),
	.arm_valid(arm_valid),
	.rs_play(rs_play),
	.statusUpdate(rs_update),
	.selected_slot(rs_slot)
);

// The menu's Reset (and the board's user button) is passed to the ARM, which
// starts the movie again; nothing in here needs it.
reg [7:0] reset_cnt = 0;
always @(posedge clk_sys) begin
	reg old_reset;
	old_reset <= status[0] | buttons[1];
	if (~old_reset & (status[0] | buttons[1])) reset_cnt <= reset_cnt + 1'd1;
end

// Mouse movement is added up here, because packets come faster than the ARM
// reads them; the ARM works from the difference between two reads.
reg [15:0] mouse_x = 0, mouse_y = 0;
reg  [7:0] mouse_w = 0;
always @(posedge clk_sys) begin
	reg old_stb;
	old_stb <= ps2_mouse[24];
	if (old_stb != ps2_mouse[24]) begin
		mouse_x <= mouse_x + {{8{ps2_mouse[4]}}, ps2_mouse[15:8]};
		mouse_y <= mouse_y - {{8{ps2_mouse[5]}}, ps2_mouse[23:16]};
		mouse_w <= mouse_w + ps2_mouse_ext[7:0];
	end
end

wire swap = status[7];

////////////////////////////  TIMING  ///////////////////////////////////

wire       DOTCLK_out, HSYNC_out, VSYNC_out, HDE, VDE, dot_ce;
wire [8:0] h_cnt, v_cnt;

// The menu lists 0,+1,+2,+3,-3,-2,-1: item 4 is -3.
function signed [2:0] pos(input [2:0] item);
	pos = (item < 3'd4) ? item : item + 3'd1;
endfunction

snes_timing timing
(
	.clk(clk_sys),
	.hpos(pos(status[14:12])),
	.vpos(pos(status[17:15])),
	.dotclk(DOTCLK_out),
	.dot_ce(dot_ce),
	.h_cnt(h_cnt),
	.v_cnt(v_cnt),
	.field(),
	.hsync(HSYNC_out),
	.vsync(VSYNC_out),
	.hde(HDE),
	.vde(VDE)
);

/////////////////////////////  DDR3  ////////////////////////////////////

wire [7:0] R_out, G_out, B_out;
wire       snd_rdy;

assign DDRAM_CLK = clk_sys;
flash_ddr ddr
(
	.*,
	.clk(clk_sys),
	.reset(RESET | ~clock_locked),
	.dotclk(DOTCLK_out),
	.r(R_out), .g(G_out), .b(B_out),

	.aud_rdy(snd_rdy),
	.aud_l(AUDIO_L),
	.aud_r(AUDIO_R),

	.joy0(swap ? joystick_1 : joystick_0),
	.joy1(swap ? joystick_0 : joystick_1),
	.joy2(joystick_2),
	.joy3(joystick_3),
	.analog(swap ? {r_analog_0, l_analog_0, r_analog_1, l_analog_1}
	             : {r_analog_1, l_analog_1, r_analog_0, l_analog_0}),
	.mouse({ps2_mouse[2:0], mouse_w, mouse_y, mouse_x}),
	.aud_typical(status[30]),
	.osd(OSD_STATUS)
);

/////////////////////////////  AUDIO  ///////////////////////////////////

assign AUDIO_S   = 1;
assign AUDIO_MIX = status[20:19];

snes_audio_clock audio_clock
(
	.clk(clk_sys),
	.typical(status[30]),
	.snd_rdy(snd_rdy)
);

/////////////////////////////  VIDEO  ///////////////////////////////////
// From SNES.sv, with frame_hres always on and no interlace.

reg  [7:0] R, G, B;
reg        HSync, HSYNC;
reg        VSync, VSYNC;
reg        HBlank = 1;
reg        VBlank = 1;
reg        DOTCLK;

always @(posedge clk_sys) begin
	DOTCLK <= DOTCLK_out;
	if (DOTCLK ^ DOTCLK_out) begin
		R <= R_out;
		G <= G_out;
		B <= B_out;
		HSYNC  <= HSYNC_out;
		VSYNC  <= VSYNC_out;
		HBlank <= ~HDE;
		VBlank <= ~VDE;
	end
end

reg ce_pix;
always @(posedge CLK_VIDEO) begin
	reg [2:0] pcnt;
	reg old_dotclk;

	pcnt <= pcnt + 1'd1;
	old_dotclk <= DOTCLK;
	if (~old_dotclk & DOTCLK & ~HBlank & ~VBlank) pcnt <= 1;

	ce_pix <= !pcnt[1:0];

	if (pcnt == 3) {HSync, VSync} <= {HSYNC, VSYNC};
end

wire [2:0] scale = status[36:34];
wire [2:0] sl = scale ? scale - 1'd1 : 3'd0;
wire       scandoubler = scale || forced_scandoubler;
assign     VGA_SL = sl[1:0];

wire vga_de;
video_mixer #(.LINE_LENGTH(520), .GAMMA(1)) video_mixer
(
	.*,
	.hq2x(scale == 1),
	.freeze_sync(),
	.VGA_DE(vga_de)
);

wire [1:0] ar = status[33:32];
video_freak video_freak
(
	.*,
	.VGA_DE_IN(vga_de),
	.ARX((!ar) ? 12'd64 : (ar - 1'd1)),
	.ARY((!ar) ? 12'd49 : 12'd0),
	.CROP_SIZE(12'd0),
	.CROP_OFF(5'd0),
	.SCALE(status[41:40])
);

endmodule
