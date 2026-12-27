# The Flash collection

Source: Flashpoint Archive. Its catalogue is `Flashpoint/Data/flashpoint.sqlite`
inside the Infinity download
(`https://download.unstable.life/archive/infinity/Flashpoint-Infinity-14_2_0.zip`,
1.8 GB). Figures below are from that catalogue, dated 2026-12-19.

## What is in it

- 171,391 Flash entries: 140,237 games and 31,154 animations.
- 158,021 of them have a file of their own to download, 854 GB in all
  (games 783 GB, animations 72 GB). The other 13,370 have none listed.
- By size of the download:

      under 1 MB       73,875     27 GB
      1 to 5 MB        61,267    150 GB
      5 to 10 MB       14,109     97 GB
      10 to 20 MB       5,210     71 GB
      20 to 50 MB       2,215     68 GB
      50 to 100 MB        676     46 GB
      100 to 500 MB       520    103 GB
      over 500 MB         149    292 GB

- So everything under 50 MB is 156,676 entries in 413 GB, and 669 entries
  make up more than a third of the total.

## Fetching one entry

`https://download.flashpointarchive.org/gib-roms/Games/<gameId>-<ms>.zip`

`gameId` is `game_data.gameId`; `ms` is `game_data.dateAdded` as milliseconds
since 1970 (UTC). Take the newest `game_data` row of a game. The size and
SHA-256 in that row check the download.

The ZIP holds `content/<host>/<path>`, a copy of the web site the movie came
from. `game_data.launchCommand` is the address to start: a movie in 151,026
entries, a web page in about 5,300, a folder in 936, and other things in a few
hundred. It can carry a query string, which the movie reads as its parameters.

## The downloader

`flashpoint_grabber.py` (with the other collection tools, not in this
repository) reads the catalogue and fetches what is asked for: games or
animations, up to a size, or by title. It can be stopped and started again.

- Each download is checked against the size and SHA-256 in the catalogue.
- It then writes the start address as the **first line of the ZIP comment**;
  whatever comment was there follows it. The files inside are untouched, but
  the ZIP no longer has Flashpoint's checksum.
- Entries become `Games/<letter>/<Title>.zip` and `Animations/<letter>/...`,
  with `#` for titles that do not start with A to Z.
- 7,714 entries carry the catalogue's "Adult" tag; `--no-adult` leaves them out.

## How the player starts a ZIP

The ZIP is served to the movie as a small web: address -> `content/<host>/<path>`.

1. The first line of the comment, if it is an address in the ZIP.
2. If that is a web page or folder, the first movie the page mentions that the
   ZIP has, with the variables (flashvars) the page hands it. Pages inside
   frames are followed, two deep.
3. With no comment, a guess from the names and sizes of the movies.

`Flash --what <files>` lists what each file would start. A random sample of 40
page entries (2026-12-26) all gave a movie; that says the page was understood,
not that every one of those movies plays.
