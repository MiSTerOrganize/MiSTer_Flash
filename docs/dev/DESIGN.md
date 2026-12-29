# MiSTer Flash - design

Hybrid MiSTer Frontier core: Ruffle (Flash Player emulator, Rust, MIT/Apache-2.0)
runs on the ARM; the FPGA outputs video and audio with the **MiSTer SNES core's
exact timing and paths**.

Decisions (owner, 2026-11-16):
- Renderer: a **new CPU render backend** for Ruffle (tiny-skia based). Ruffle has
  only wgpu / WebGL / canvas / null backends - none can run without a GPU, and the
  DE10-Nano ARM side has none.
- Output width: **512x224, SNES hires mode** (same line and frame timing as SNES
  256 mode, dot clock doubled).

Sources read: MiSTer-devel/SNES_MiSTer HEAD (SNES.sv, rtl/PPU.vhd, rtl/PPU_PKG.vhd,
rtl/DSP.vhd, rtl/DSP_PKG.vhd, rtl/pll/pll_0002.v); ruffle-rs/ruffle `35881ef6`.

## 1. SNES video timing (NTSC) - to reproduce exactly

| Item | SNES core value | Where |
|---|---|---|
| clk_sys (MCLK) | 21.477270 MHz | pll outclk_2 |
| CLK_VIDEO | 42.954540 MHz | pll outclk_1 |
| clk_mem (DDR/SDRAM) | 85.909080 MHz | pll outclk_0 |
| Dot | 4 MCLK (dots 323 and 327 are 6 MCLK: "long dots") | PPU.vhd:323 |
| Dots per line | H_CNT 0..339 (DOT_NUM 340) = 1364 MCLK | PPU_PKG |
| Line rate | 21477270 / 1364 = 15,745.8 Hz | |
| Lines per frame | 262 (LINE_NUM_NTSC) | PPU_PKG |
| Short line | one line per frame 4 MCLK shorter on alternate (non-interlace) frames - LAST_DOT DOT_NUM-1 vs DOT_NUM | PPU.vhd:804-818 |
| Frame rate | ~60.099 Hz | |
| Horizontal active (HDE) | H_CNT 19..275 = 256 dots | PPU.vhd:876-877 |
| HSYNC | H_CNT 296, 24 dots wide | PPU_PKG HSYNC_START, PPU.vhd:879-880 |
| Vertical active | 224 lines (LAST_VIS_LINE 0xE0; 239 with overscan) | PPU.vhd:823 |
| VSYNC | line 236, 3 lines | PPU_PKG, PPU.vhd:887-888 |
| ce_pix | every 8 CLK_VIDEO in 256 mode (5.369 MHz), every 4 in hires (10.739 MHz); re-phased to DOTCLK at each active dot | SNES.sv:935-957 |
| Hires 512 | same counters, two pixels per dot (frame_hres) | SNES.sv:941-954 |
| video_mixer | LINE_LENGTH 520, GAMMA 1 | SNES.sv:966 |
| video_freak AR | V224: ARX 64 / ARY 49 (else 2048/1673) | SNES.sv:58-59 |

**Hybrid adaptation.** The PPU is replaced by a DDR3 frame reader, but the
timing generator is the PPU's counter logic copied verbatim (dot counter,
long dots, alternate-frame short line, HDE/HSYNC/VSYNC positions, 224-line
VDE), driving DOTCLK / HBlank / VBlank / HSYNC / VSYNC into the same
ce_pix / frame_hres / video_mixer / video_freak block taken from SNES.sv.
The reader is permanently in hires (frame_hres = 1) and supplies two pixels
per dot from 512x224 buffers of 32-bit R G B x pixels. The memory map is at the
top of `fpga/rtl/flash_ddr.sv`; `fpga/sim/run.sh` checks both. The only additions
are the CRT position options, which move the sync pulses and never change a line
or frame length.

**No hires-off option (owner, 2026-11-16).** SNES.sv has an OSD switch
(status[42]) that clears frame_hres. The port is hires on purpose and has no
256-wide picture to fall back to, so that option is left out of CONF_STR and
frame_hres is tied to 1 at both 15 kHz and 31 kHz (scandoubler) output.

**CRT.** Hires keeps SNES line and frame timing (15.7 kHz / 60.10 Hz) with a
10.74 MHz dot clock. The SNES core already drives 15 kHz CRTs at this rate for
every game, since frame_hres is forced on whenever the scandoubler is off.

## 2. SNES audio path - to reproduce exactly

| Item | SNES core value |
|---|---|
| Sample clock | CEGen MCLK 21,477,270 -> ACLK 4,104,960 Hz ("real", default) or 4,096,000 ("typical", status[30]) |
| Samples | one per 128 CE (32 steps x 4 substeps) = **32,070 Hz** real / 32,000 Hz typical |
| Format | signed 16-bit stereo, AUDIO_S = 1 |
| Output | registered AUDIO_L/R updated on SND_RDY, held between samples |
| Mix | saturating 17-bit add with MSU-1 audio (SNES.sv:1376-1384) |
| AUDIO_MIX | status[20:19] |
| Framework | sys/audio_out filters and resamples to 48 kHz as for every core |

**Hybrid adaptation.** Ruffle's mixer is asked for 32,070 Hz stereo s16. The
ARM writes samples into a DDR3 ring; the FPGA reads one stereo sample per
CEGen(21,477,270 -> 4,104,960)/128 enable on clk_sys and holds it on
AUDIO_L/R, exactly like SND_RDY. There is no DSP and no MSU, so the mix
stage reduces to the ring sample (the saturating adder is kept with a zero
second input so the path is identical). The "Typical" 32,000 Hz option is
kept as in SNES (status bit), with Ruffle reconfigured to match.

This differs from the Frontier default (48 kHz ARM ring) on purpose: the
owner asked for the SNES audio path.

## 3. ARM side

- Ruffle core + `ruffle_render_tinyskia` (new) + audio backend writing the
  DDR3 ring + input from DDR3 joystick/keyboard/mouse words.
- Stage size from the SWF header; content letterboxed into 512x224 with
  Flash's scale rules (showAll), drawn directly at output size so no
  downscale pass is needed.
- Rust, `armv7-unknown-linux-gnueabihf`, built in CI in
  arm32v7/debian:bullseye-slim (glibc 2.31), `-C target-cpu=cortex-a9`,
  NEON. No GPU, no winit, no cpal.
- Frontier standard pieces: `_handler.sh`, Master_Daemon dispatch, `.s0`
  content mount (SWF or ZIP), pause menu, recorder, logs under
  /media/fat/logs/Flash/.

### Time

One step of the movie is one SNES picture (60.10 a second), counted by the
core. Ruffle's clock stands still inside a step, so a movie sees the same
times on every machine; that and the recorded inputs make a recording exact.
When drawing takes longer than a picture, the movie catches up without
drawing; when it is far behind, steps are dropped and it runs slower.

### Threads

- Main, on core 0: the movie's logic and drawing.
- Sound, on core 1: mixes into the DDR3 ring. It keeps 1,066 samples ahead,
  and more once a movie has run dry.
- Card: saving, logging and looking for a new pick. The SD card can stand
  still for seconds, and the movie must not.

### Controls

- `input.rs` turns pads, keyboard and mouse into Flash's events; a game's
  come from three places, each changing the one before: the usual ones in the
  program, `config/Flash/layouts.txt` with the games we know, which updates
  replace, and `config/Flash/<movie>.txt`, the player's own. The pause menu
  writes that last file and keeps what was put there by hand. The program also
  carries a copy of `layouts.txt`, for a card without one. Its second half is made
  by `tools/layouts_from_notes.py` from Flashpoint's descriptions; run that again
  instead of editing it.
- `wanted.rs` makes the layout for a movie that `layouts.txt` does not know. It
  reads the scripts without running them, both kinds: which key codes are
  compared, asked for or kept in variables with a name like `jumpKey`, and what
  is named close by, which tells jumping from shooting. Key lists that Stencyl
  keeps outside the scripts are read too, and library code is skipped. If the
  first movie asks for no keys, the others in the ZIP are read. It gives up after
  a fixed number of steps. `Flash --keys <files>` prints what it finds. In 170
  games whose keys Flashpoint describes, 215 of 255 actions get a button and
  139 games are complete; the usual buttons alone manage 163 and 101. What it
  cannot read: packed movies, and games that are given their keys while running.
- A recording holds all of its movie's controls, so other files on another
  card do not change it.
- `games.rs` can also move a slider's handle with a stick and click a fixed
  place with a button, which makes a mouse game a pad game. It looks at the
  stage, not at the clock, so recordings stay exact.
- `buttons.rs` lets A press the movie's own buttons. Ruffle says what can be
  clicked, and how often the movie has asked for keys, which is how it guesses
  whether a game is being played: one that asks for keys and shows no menu is.
  Buttons that are on the screen during play are left alone until they are gone,
  and links that only open a web page are left out. `FLASH_BUTTONS=1` prints what
  it sees and picks. `Menu = Click` in `layouts.txt` is for menus it cannot see.
- Where there is nothing to press and the game has not begun, A clicks the
  middle and presses Space and Enter as well.
- The right stick is a mouse and RB its button, from the start. Using it puts
  the yellow frame away until the player goes back to the D-pad or left stick.
  Where a game has a key on RB, RB clicks from the first push of the stick on.
- A notice says that a game uses the mouse when its scripts read where the
  mouse is (`Wanted::wants_mouse`; `Flash --keys` prints it).
- The MiSTer menu shows a ZIP as a folder. A movie picked inside one starts from
  there, with the rest of the ZIP as its web site, and has its own saves unless
  it is the movie the ZIP starts with anyway.
- All-in-one SWF: the movie, then a ZIP with the other files, in one `.swf`. The
  ZIP's comment holds the address and `movie <bytes> <name>`. `--swf` makes them
  and compares each with its ZIP, file by file. Of 100 random games all played
  the same as their ZIP; a bare SWF did not in 12 of 20 games with more files.

## 4. CPU renderer

- `raster.rs` fills paths on Flash's 4x4 sample grid (1x1 at low quality) with
  integer blending. It keeps the outlines of parts drawn twice in the same
  place in a store of limited size (16 MB at most), since scenery stands still
  and animations go round. That took Madness Interactive's drawing to less
  than a third.
- Filters, `BitmapData.draw`, Stage3D and Pixel Bender are done in software too.
  AGAL runs on the CPU; shaders that only place a flat picture and tint it, as
  2D engines such as Starling use, are recognised and drawn directly
  (`flat3d.rs`), about ten times as fast.
- Smoothed pictures are mixed 64 pixels at a time; only those at a picture's
  edge are done one by one.
- Ruffle's own image tests: 281 pass, 103 fail, 10 skipped. In 70 of the 103
  the difference is an edge rounded one pixel or one shade differently, which
  cannot be seen (`tools/reftest/visible.py` sorts them). Most of the rest are
  places where Ruffle itself does not match Flash yet.

### Changes to Ruffle

`tools/ruffle.sh` puts the pinned Ruffle in `/opt/ruffle` with `patches/*.patch`, and `Cargo.toml` takes it from there.

- 0001: names keep their case-insensitive hash, plain property lookups search once, and memory is cleaned up less often.
- 0002: a clip keeps the reference scripts use for it, instead of spelling out its path every time.
- 0003: a step in which the movie has nothing to do costs almost nothing.
- 0004: a goto in an ActionScript 1 or 2 movie no longer walks the whole stage for ActionScript 3's sake, and children are found by the hash of their name.
- 0005: pictures of 1 MB and more are unpacked by a background thread as soon as they are read, up to 64 MB ahead. A level's background no longer stops the game when it first appears.
- 0006: H.264 video, decoded by OpenH264 built from its source.
- 0007: Perlin noise is made faster, and objects used as keys are listed in the same order on every machine, which recordings need.
- 0008: the player may look at the stage, for `games.rs`.
- 0009: taking the first thing off a long list no longer moves all the others in the table of names.
- 0010: the player is told what can be clicked and how often the movie asks for keys, for `buttons.rs`.

Check a patch with `tools/reftest/scripts.sh` (1,570 script tests; the results must match a build without it).

## 5. Order of work

1. CPU renderer on the PC: render SWFs headless to PNG, compare against
   Ruffle desktop (wgpu) screenshots.
2. ARM cross-build in Docker, run on the MiSTer headless, measure fps.
3. FPGA: Template_MiSTer + SNES timing generator + DDR3 reader + SNES
   audio path. Simulate against SNES PPU counter output before Quartus.
4. Frontier integration (handler, DB, pause menu, recorder, CI workflows).
