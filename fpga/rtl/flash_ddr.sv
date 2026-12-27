//============================================================================
//  The link between the FPGA and the Flash player on the ARM, through DDR3.
//
//  Everything runs on the SNES master clock (21.47727 MHz): one 64-bit word
//  is one SNES dot, which is two 32-bit pixels, so a line is 256 words out of
//  the 1364 clocks a line lasts. No clock crossings.
//
//  Memory, from 0x3A000000 (all words 64-bit, little endian):
//    000 CTRL    ARM   [1:0] frame buffer to show, [31:2] frame number (0 = none)
//                      [34:32] replay slot, [47:40] slot change count
//    008 JOY0    FPGA  [31:0] pad 1, [34:32] OSD replay slot, [47:40] play count
//    010 JOY1    FPGA  [31:0] pad 2   (JOY2 018, JOY3 020)
//    028 ANALOG  FPGA  [15:0] pad 1 left stick, [31:16] pad 1 right stick,
//                      [47:32] pad 2 left stick, [63:48] pad 2 right stick
//    030 MOUSE   FPGA  [15:0] x and [31:16] y running totals (y grows down),
//                      [39:32] wheel running total, [42:40] left/right/middle
//    038 STATUS  FPGA  [15:0] vblank count, [17:16] buffer on screen,
//                      [27:20] key event count, [35:28] reset count,
//                      [36] 32,000 Hz audio, [37] OSD open, [63:56] = 1 (layout)
//    040 AUD_W   ARM   [31:0] stereo samples written since start
//    048 AUD_R   FPGA  [31:0] stereo samples read (a multiple of 16)
//    200 KEYS    FPGA  64 words, event n at n % 64: [8:0] code, [9] pressed,
//                      [23:16] the event's own number
//    010000      ARM   audio ring, 4096 samples: s16 left, s16 right
//    100000      ARM   frame buffers 0, 1, 2 (0x80000 apart), 512x224, R G B x
//
//  Each word has one writer. CTRL and AUD_W are cleared once when the core
//  starts, so a frame left behind by another core is never shown.
//
//  Copyright (C) 2026 MiSTer Organize. GPL-3.0
//============================================================================

module flash_ddr
(
	input             clk,
	input             reset,          // framework reset: hold off DDR3

	input             DDRAM_BUSY,
	output      [7:0] DDRAM_BURSTCNT,
	output     [28:0] DDRAM_ADDR,
	input      [63:0] DDRAM_DOUT,
	input             DDRAM_DOUT_READY,
	output            DDRAM_RD,
	output     [63:0] DDRAM_DIN,
	output      [7:0] DDRAM_BE,
	output            DDRAM_WE,

	// timing
	input             dotclk,
	input             dot_ce,
	input       [8:0] h_cnt,
	input       [8:0] v_cnt,

	// picture: changes with dotclk, two pixels per dot
	output      [7:0] r,
	output      [7:0] g,
	output      [7:0] b,

	// audio
	input             aud_rdy,        // one clock per output sample
	output reg [15:0] aud_l = 0,
	output reg [15:0] aud_r = 0,

	// inputs for the ARM
	input      [31:0] joy0, joy1, joy2, joy3,
	input      [63:0] analog,
	input      [42:0] mouse,
	input      [10:0] ps2_key,
	input       [7:0] reset_cnt,
	input             aud_typical,
	input             osd,

	// replay slot, shared with the pause menu
	input             rs_play,
	input       [2:0] rs_slot,
	output reg  [2:0] arm_slot = 0,
	output reg  [7:0] arm_seq = 0,
	output reg        arm_valid = 0
);

localparam [28:0] BASE  = 29'h07400000;        // 0x3A000000 / 8
localparam [28:0] CTRL  = BASE;
localparam [28:0] INPUT = BASE + 29'h1;        // JOY0..STATUS, 7 words
localparam [28:0] AUD_W = BASE + 29'h8;
localparam [28:0] AUD_R = BASE + 29'h9;
localparam [28:0] KEYS  = BASE + 29'h40;
localparam [28:0] RING  = BASE + 29'h2000;     // 0x10000
localparam [28:0] FRAME = BASE + 29'h20000;    // 0x100000, 0x10000 words apart

localparam [7:0] LAYOUT = 8'd1;
localparam [4:0] STALE  = 5'd30;               // vblanks without a new frame number

//---------------------------------------------------------------- DDR3 port
reg  [28:0] addr;
reg   [7:0] burst;
reg  [63:0] din;
reg         rd = 0, we = 0;
assign DDRAM_ADDR     = addr;
assign DDRAM_BURSTCNT = burst;
assign DDRAM_DIN      = din;
assign DDRAM_BE       = 8'hFF;
assign DDRAM_RD       = rd;
assign DDRAM_WE       = we;

//------------------------------------------------------------- line buffers
// Two lines: one on screen, the next one being filled.
// Read data, one clock later: it comes from the far side of the chip, and the
// sound memory below needs it to hold still.
reg [63:0] dout;
reg        dout_ready;
always @(posedge clk) begin
	dout       <= DDRAM_DOUT;
	dout_ready <= DDRAM_DOUT_READY;
end

(* ramstyle = "M10K" *) reg [63:0] line[0:511];
reg         line_we;
reg   [8:0] line_wa;
reg  [63:0] line_wd;
always @(posedge clk) if (line_we) line[line_wa] <= line_wd;

// Dot h_cnt+1 starts on the next clock after dot_ce; its word must be ready then.
wire  [8:0] scr_y = v_cnt - 1'd1;
wire  [7:0] scr_x = h_cnt[7:0] - 8'd19;
reg  [63:0] pix;
always @(posedge clk) if (dot_ce) pix <= line[{scr_y[0], scr_x}];

reg         show = 0;
wire [31:0] px = dotclk ? pix[31:0] : pix[63:32];
assign {b, g, r} = show ? px[23:0] : 24'd0;

//--------------------------------------------------------------- audio FIFO
(* ramstyle = "MLAB, no_rw_check" *) reg [63:0] afifo[0:31];
reg   [5:0] af_w = 0;                          // words written
reg   [6:0] af_r = 0;                          // samples read
wire  [5:0] af_level = af_w - af_r[6:1];
wire [63:0] af_q = afifo[af_r[5:1]];
always @(posedge clk) if (aud_rdy && af_level != 0) begin
	{aud_r, aud_l} <= af_r[0] ? af_q[63:32] : af_q[31:0];
	af_r <= af_r + 1'd1;
end

//--------------------------------------------------------------- key events
reg   [9:0] kq[0:15];
reg   [3:0] kq_w = 0, kq_r = 0;
reg   [7:0] key_cnt = 0;
reg         old_key = 0, key_init = 0;
always @(posedge clk) begin
	old_key  <= ps2_key[10];
	key_init <= 1;
	if (key_init && old_key != ps2_key[10]) begin
		kq[kq_w] <= ps2_key[9:0];
		kq_w     <= kq_w + 1'd1;
	end
end

//------------------------------------------------------------- frame choice
reg   [1:0] buf_sel = 0;
reg  [29:0] frame_no = 0;
reg   [4:0] stale = 0;
reg  [15:0] vbl_cnt = 0;

reg   [7:0] play_cnt = 0;
always @(posedge clk) if (rs_play) play_cnt <= play_cnt + 1'd1;

wire [63:0] status = {LAYOUT, 18'd0, osd, aud_typical, reset_cnt, key_cnt, 2'd0, buf_sel, vbl_cnt};

//---------------------------------------------------------------- the engine
typedef enum reg [3:0] {
	START, CLEAR, IDLE, LINE_D, CTRL_D, INPUTS, KEY, KEY_CNT, AUDW_D, AUD_D, LAST_WR
} state_t;
state_t     state = START;

reg   [7:0] cnt;
reg         half;                              // second burst of a line
reg   [7:0] fetch_y;
reg         want_line = 0, want_ctrl = 0, want_aud = 0;
reg  [31:0] aud_pos = 0;                       // samples taken from the ring
wire [31:0] aud_avail = dout[31:0] - aud_pos;
reg   [2:0] in_n;

wire line_tick = dot_ce && h_cnt == 9'd276;    // the picture has just ended

always @(posedge clk) begin
	line_we <= 0;

	if (line_tick) begin
		if (v_cnt < 9'd224) begin want_line <= 1; fetch_y <= v_cnt[7:0]; end
		if (v_cnt == 9'd225) want_ctrl <= 1;
		if (v_cnt[0]) want_aud <= 1;           // 7,873 a second, 16 samples each at most
	end

	if (!DDRAM_BUSY) begin rd <= 0; we <= 0; end

	if (reset) begin
		state     <= START;
		arm_valid <= 0;
		rd <= 0; we <= 0;
		want_line <= 0; want_ctrl <= 0; want_aud <= 0;
	end
	else case (state)
		START: begin
			addr <= CTRL; din <= 0; burst <= 1; we <= 1;
			state <= CLEAR;
		end

		CLEAR: if (we && !DDRAM_BUSY) begin
			if (addr == CTRL) begin addr <= AUD_W; we <= 1; end
			else begin
				aud_pos <= 0;
				show    <= 0;
				frame_no <= 0;
				state   <= LAST_WR;               // publish the read count as well
				addr <= AUD_R; din <= 0; we <= 1;
			end
		end

		IDLE: begin
			burst <= 1;
			if (want_line) begin
				want_line <= 0;
				addr  <= FRAME + {11'd0, buf_sel, fetch_y, 8'd0};
				burst <= 8'd128;
				half  <= 0;
				cnt   <= 0;
				rd    <= show;
				if (show) state <= LINE_D;
			end
			else if (want_ctrl) begin
				want_ctrl <= 0;
				vbl_cnt <= vbl_cnt + 1'd1;
				addr  <= CTRL; rd <= 1;
				state <= CTRL_D;
			end
			else if (kq_r != kq_w) begin
				addr  <= KEYS + key_cnt[5:0];
				din   <= {40'd0, key_cnt, 6'd0, kq[kq_r]};
				we    <= 1;
				state <= KEY;
			end
			else if (want_aud) begin
				want_aud <= 0;
				if (af_level <= 6'd24) begin
					addr  <= AUD_W; rd <= 1;
					state <= AUDW_D;
				end
			end
		end

		LINE_D: if (dout_ready) begin
			line_we <= 1;
			line_wa <= {fetch_y[0], half, cnt[6:0]};
			line_wd <= dout;
			cnt     <= cnt + 1'd1;
			if (&cnt[6:0]) begin
				cnt <= 0;
				if (half) state <= IDLE;
				else begin
					half <= 1;
					addr <= addr + 29'd128;
					rd   <= 1;
				end
			end
		end

		CTRL_D: if (dout_ready) begin
			arm_slot  <= dout[34:32];
			arm_seq   <= dout[47:40];
			arm_valid <= 1;
			frame_no  <= dout[31:2];
			if (dout[31:2] != frame_no) stale <= 0;
			else if (stale != STALE) stale <= stale + 1'd1;
			show    <= dout[31:2] != 0 && dout[1:0] != 2'd3 &&
			           (dout[31:2] != frame_no || stale != STALE);
			if (dout[1:0] != 2'd3) buf_sel <= dout[1:0];
			in_n  <= 0;
			state <= INPUTS;
		end

		INPUTS: if (!we || !DDRAM_BUSY) begin
			if (in_n == 3'd7) state <= IDLE;
			else begin
				addr <= INPUT + in_n;
				we   <= 1;
				in_n <= in_n + 1'd1;
				case (in_n)
					0: din <= {16'd0, play_cnt, 5'd0, rs_slot, joy0};
					1: din <= joy1;
					2: din <= joy2;
					3: din <= joy3;
					4: din <= analog;
					5: din <= mouse;
					default: din <= status;
				endcase
			end
		end

		// The event first, then the count that says it is there.
		KEY: if (!DDRAM_BUSY) begin
			key_cnt <= key_cnt + 1'd1;
			kq_r    <= kq_r + 1'd1;
			state   <= KEY_CNT;
		end

		KEY_CNT: begin
			addr <= INPUT + 29'd6; din <= status; we <= 1;
			state <= LAST_WR;
		end

		AUDW_D: if (dout_ready) begin
			state <= IDLE;
			if (aud_avail > 32'd4096) aud_pos <= {dout[31:4], 4'd0};
			else if (aud_avail >= 32'd16) begin
				addr  <= RING + aud_pos[11:1];
				burst <= 8'd8;
				rd    <= 1;
				cnt   <= 0;
				state <= AUD_D;
			end
		end

		AUD_D: if (dout_ready) begin
			afifo[af_w[4:0]] <= dout;
			af_w <= af_w + 1'd1;
			cnt  <= cnt + 1'd1;
			if (cnt[2:0] == 3'd7) begin
				aud_pos <= aud_pos + 32'd16;
				addr  <= AUD_R; burst <= 1;
				din   <= aud_pos + 32'd16;
				we    <= 1;
				state <= LAST_WR;
			end
		end

		// Wait for the last write to be taken.
		LAST_WR: if (!DDRAM_BUSY) state <= IDLE;

		default: state <= IDLE;
	endcase
end

endmodule
