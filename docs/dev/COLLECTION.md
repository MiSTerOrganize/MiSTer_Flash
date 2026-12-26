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
from. `game_data.launchCommand` is the address of the movie to start, so it
also gives its path under `content/`. A few launch commands carry a query
string, which the movie reads as its parameters.

## For the player

- A movie can load other files from its own site and from others, so the ZIP
  has to be served as a small web: address -> `content/<host>/<path>`.
- Starting straight from the ZIP keeps an entry as one file and keeps the
  name and checksum Flashpoint gives it.
