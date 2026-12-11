Config-load probe. Copy these two files into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini

Start the title, load a save, and let it sit for about two minutes. The probe
does not change the radio, donors, metadata, or any AWC. It only scans this
process's memory for the decoded family-86/166 audio-config buffers.

Send `extended-radios.log`. Look for `[config] family-86 candidate`,
`[config] family-166 candidate`, and `[config] scan N done`.
