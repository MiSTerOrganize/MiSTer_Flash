# MiSTer Flash

<a href="https://github.com/sponsors/MiSTerOrganize"><img src="https://img.shields.io/badge/Sponsor-%E2%9D%A4-db61a2?logo=GitHub&style=for-the-badge" alt="Sponsor" width="190"></a>

Plays Flash games and animations on MiSTer FPGA. [Ruffle](https://github.com/ruffle-rs/ruffle), the Flash Player emulator, runs on the ARM side; the FPGA sends out the picture and sound itself, so it works on a CRT as well as over HDMI.

## What it does

- **Picture** - 512x224 at 60.10 Hz with the timing of the MiSTer SNES core in its high-resolution mode. The whole stage of the movie is always on the screen.
- **Sound** - 32,070 Hz stereo, clocked the way the SNES core clocks it.
- **Movies** - `.swf` files, and `.zip` files that hold a movie together with the other files of its web site, such as those of Flashpoint Archive. The MiSTer menu shows a ZIP as a folder: go into it and pick the `.swf`. A `.swf` can also carry those other files itself, so that the game is one file which starts with one press; `Flash --swf <folder> <zips>` makes such files from ZIPs.
- **Controls** - two pads, a mouse and a keyboard. Every pad button can be set for each movie.
- **Recordings** - eight for each movie. A recording plays back exactly, on any MiSTer.
- **Saves** - what a game stores is kept for each movie.

## Installing

1. Add this to `downloader.ini` on the SD card, if it is not there yet:

   ```ini
   [MiSTerOrganize/MiSTer_Frontier]
   db_url = https://raw.githubusercontent.com/MiSTerOrganize/MiSTer_Frontier/db/db.json.zip
   ```

   With `filter = flash` below it you get only this core; the other choices are in the [MiSTer Frontier README](https://github.com/MiSTerOrganize/MiSTer_Frontier#choosing-what-to-install-filters).
2. Run `update_all` from the Scripts menu.
3. Run `Install_MiSTer_Frontier` from the Scripts menu once. If you already have another Frontier core, you have done this.
4. Put your movies in `games/Flash/`. None come with the core.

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

**Each game gets its own buttons.** When a game loads, the core reads which keys it uses and puts them on the pad: moving on the D-pad and left stick, whether the game uses the arrow keys or W A S D, and jumping, shooting and the rest on A, X, B and Y first, then LB and RB. To see what each button does, press Start and open **Options**, **Controls**; you can change them there too.

A few games hide their keys, and some use only a mouse. Those get these buttons on an Xbox pad:

| Button | Pad 1 | Pad 2 |
|---|---|---|
| D-pad or left stick | Arrow keys | W A S D |
| A | Space | F |
| B | Ctrl | G |
| X | Z | R |
| Y | X | T |
| LB | Shift | Q |
| RB | Mouse click | E |
| Right stick | Mouse pointer | - |
| Select | Enter | Tab |
| Start | Pause menu | Pause menu |

With only one pad in use it is player 1, whatever number the MiSTer gave it.

**Starting a game:** press A. On a title screen it also clicks and presses Space and Enter, so "click to start", "press Space" and "press Enter" all work.

**Menus:** when a movie has buttons on the screen, such as Play, just press A. If there are several, a yellow frame shows which one A will press, and the D-pad or left stick moves it. Once you are playing, A goes back to its normal job. If the core guesses wrong in a game, turn **Menu buttons** off in the pause menu under **Options**, **Controls**. Some games draw their own buttons, which the core cannot see; use the right stick and RB for those.

**Games made for a mouse:** the right stick moves the mouse pointer and RB clicks. A clicks as well when the pointer is on something that can be clicked. When a game looks like it needs the mouse, the core says so as it starts. **Stick pointer** in the pause menu under **Options**, **Controls** sets the speed or turns it off, and is remembered for each game. A USB mouse works too.

Change the buttons in the pause menu under **Options**, **Controls**. A mouse and a keyboard work as on a PC; **F11** opens the pause menu.

**Each game keeps its own controls.** What you change in the menu is written to `config/Flash/<game>.txt` on the SD card, for that game only. You can also write the file yourself, with one line for each button that should be different:

    A = S
    X = Ctrl
    Pad 2 A = F

It can make a button click somewhere in the movie too; the top of `config/Flash/layouts.txt` shows how. That file has the controls that come with the core. Updates replace it, but never your own files. **Reset to Default** in the menu goes back to it.

Some games come with their own controls:

- **Alien Hominid** - A jumps, X shoots. A also presses the Go! buttons and skips the tutorial and the opening film.
- **Fancy Pants Adventures** (World 2 and 3) - A or B jumps, X swings the pencil in World 3.
- **Mario Combat** - A jumps, X attacks, Y is the Space key.
- **The Kill Kar** (I and II) - A or B is the handbrake; in II, LB fires missiles and RB shoots.
- **Ivan Drago: Justice Enforcer** - A attacks, B, X or Y blocks, LB or RB crouches.
- **Ball Revamped**, **Goin' Up** and **A Kitty Dream** have their keys on the pad too.
- **Warthog Launch** - up and down on the D-pad or left stick pick the Warthog's place, the grenades' place, how many grenades, or the Launch button, and left and right change the one with the yellow frame. A launches. A also takes the launch back, and goes to the next level once this one is done.
- **575 more games** from Flashpoint have the keys that their own descriptions name: usually A jumps and X attacks. Most of these have not been tried one by one, so please report any that are wrong.

### Pause menu

- **Options** - volume, picture quality, frame rate display and controls. Flash has one volume for everything, so there is no separate one for music.
- **Recording** - choose one of eight slots, then record or play. Recording starts the movie from the beginning and replaces what was in the slot.
- **Reset** starts the movie again. **Quit** goes back to picking one.

The core's own menu has **Replay Slot** and **Play Replay** as well.

## Good to know

- Heavy movies run slower than on a PC. If one does, set **Quality** to Low.
- Ruffle does not support everything Flash could do, so some movies do not work yet.
- Shockwave games (`.dcr`) are new and still being worked on. 3D ones can be very slow.
- Movies that needed a web server to answer them only work as far as the files in their ZIP allow.

## Building

`tools/docker` has the compiler images, `fpga` the Quartus 17.0 project, and `docs/dev` the design notes.

    cargo test --release                    the unit tests
    python3 tools/harness/test_player.py    the whole program against a pretend FPGA

## Credits

- **Ruffle** by the Ruffle contributors (MIT / Apache-2.0)
- **dirplayer** by Igor Lira and contributors (GPL-3.0), the Shockwave player, changed here to run without a web browser
- **Liberation** and **DejaVu** fonts, for Shockwave games that use the fonts of a PC
- **OpenH264** by Cisco Systems (BSD-2-Clause), for H.264 video. It is built from its source here, which Cisco's H.264 patent licence does not cover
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
