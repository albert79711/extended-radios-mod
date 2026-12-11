Config-load probe. Copy these two files into the game's `mods` folder:

  extended-radios-probe.dll
  extended-radios.ini

Start the title, load a save, and let it sit for about two minutes. The probe
does not change the radio, donors, metadata, or any AWC. It logs decoded RPF
reads aggregated per entry (family-86 is 11,030,779 bytes; family-166 is
15,574,463) and scans memory for a contiguous decoded copy plus pointers to it.

Send `extended-radios.log`. Look for `[config] read ... total=11030779`,
`[config] size ... size=11030779`, `[config] family-86 candidate`,
`[config] family-166 candidate`, and `[config] scan N done`.
