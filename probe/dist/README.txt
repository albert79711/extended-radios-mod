Copy the contents of this folder into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini
  extended-radios/flash_fm/*.awc

Then start the title, load a save, and tune to Flash FM. The shipped INI uses
`preset=custom`: it appends 30 distinct foreign music entries to Flash FM and
serves the `extended-radios/flash_fm` playlist whenever one of them is
scheduled. The donor stations' own playback is untouched, and the target
station's stock songs/idents are excluded.

The playlist folder is resolved relative to the DLL:
  <DLL dir>/extended-radios/flash_fm/
