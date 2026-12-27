# MiSTer Flash

<a href="https://github.com/sponsors/MiSTerOrganize"><img src="https://img.shields.io/badge/Sponsor-%E2%9D%A4-db61a2?logo=GitHub&style=for-the-badge" alt="Sponsor" width="190"></a>

Plays Flash games and animations on MiSTer FPGA. [Ruffle](https://github.com/ruffle-rs/ruffle), the Flash Player emulator, runs on the ARM side; the FPGA sends out the picture and sound itself, so it works on a CRT as well as over HDMI.

**In development.** It runs on a MiSTer, and there is no release yet.

## What it does

- **Picture** - 512x224 at 60.10 Hz with the timing of the MiSTer SNES core in its high-resolution mode. The whole stage of the movie is always on the screen.
- **Sound** - 32,070 Hz stereo, clocked the way the SNES core clocks it.
- **Movies** - `.swf` files, and `.zip` files that hold a movie together with the other files of its web site, such as those of Flashpoint Archive.
- **Controls** - two pads, a mouse and a keyboard. Every pad button can be set for each movie.
- **Recordings** - eight for each movie. A recording plays back exactly, on any MiSTer.
- **Saves** - what a game stores is kept for each movie.

## Where files go

| What | Folder on the SD card |
|---|---|
| Movies | `games/Flash/`, for example in `Games` and `Animations` |
| Saves and button settings | `saves/Flash/<movie>/` |
| Recordings | `replays/Flash/` |
| Log | `logs/Flash/` |

## Playing

1. Start the Flash core from the MiSTer menu.
2. Open the core's menu and choose **Load Flash**.
3. Pick a movie. You can pick another at any time.

### Buttons

Names are those of a SNES pad.

| Button | Pad 1 | Pad 2 |
|---|---|---|
| D-pad or left stick | Arrow keys | W A S D |
| A | Ctrl | G |
| B | Space | F |
| X | X | T |
| Y | Z | R |
| L | Shift | Q |
| R | Mouse click | E |
| Select | Enter | Tab |
| Start | Pause menu | Pause menu |
| Right stick | Moves the pointer | |

Change them in the pause menu under **Options**, **Controls**. A mouse and a keyboard work as on a PC; **F11** opens the pause menu.

### Pause menu

- **Options** - volume, picture quality, frame rate display and controls. Flash has one volume for everything, so there is no separate one for music.
- **Recording** - choose one of eight slots, then record or play. Recording starts the movie from the beginning and replaces what was in the slot.
- **Reset** starts the movie again. **Quit** goes back to picking one.

The core's own menu has **Replay Slot** and **Play Replay** as well.

## Good to know

- Heavy movies run slower than on a PC. If one does, set **Quality** to Low.
- Ruffle does not support everything Flash could do, so some movies do not work yet.
- Movies that needed a web server to answer them only work as far as the files in their ZIP allow.

## Building

`tools/docker` has the compiler images, `fpga` the Quartus 17.0 project, and `docs/dev` the design notes.

    cargo test --release                    the unit tests
    python3 tools/harness/test_player.py    the whole program against a pretend FPGA

## Credits

- **Ruffle** by the Ruffle contributors (MIT / Apache-2.0)
- **OpenH264** by Cisco Systems (BSD-2-Clause), for H.264 video
- **SNES core for MiSTer** by srg320 and contributors, for the video and sound timing
- **Flashpoint Archive**, for saving the movies
- **MiSTer FPGA** by Sorgelig and contributors

## License

GPL-3.0

## Support

<p align="center">
  <a href="https://www.patreon.com/join/MiSTer_Organize">
    <img src="/assets/patreon_banner.png" alt="Support MiSTer Organize on Patreon" width="500">
  </a>
</p>
