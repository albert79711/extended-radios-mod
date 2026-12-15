# Documentation index

Start with the root [`README.md`](../README.md), [`library/music/README.md`](../library/music/README.md)
and [`probe/README.md`](../probe/README.md) for setup and usage.

## Current

- [`known-issues.md`](known-issues.md) — current bugs and open investigations.
- [`roadmap.md`](roadmap.md) — current priorities only (the old dated plan is archived).
- [`runtime-library.md`](runtime-library.md) — how the runtime DLL installs custom records,
  serves loose AWCs and hooks markers/UI.
- [`song-meta.md`](song-meta.md) — per-song `.meta` sidecar schema and marker data.

## Reference and analysis

- [`modding-reference.md`](modding-reference.md) — RVAs, structures, hash namespaces and AWC format.
- [`host-voice.md`](host-voice.md) — host/DJ mixing and premixed stations.
- [`identity-chain.md`](identity-chain.md) — station/wrapper/slot/provider record chain and cloning.
- [`exploration.md`](exploration.md) — historical exploration notes (kept as evidence).
- [`disasm-scheduler.md`](disasm-scheduler.md) — scheduler selection path analysis.
- [`disasm-trackmap.md`](disasm-trackmap.md) — track map/registry/metadata lookup analysis.
- [`radio-catalog.md`](radio-catalog.md) — generated station/song catalogue.

## Active research notes

- [`research/exit-car-audio.md`](research/exit-car-audio.md) — investigation for known issue #2.
- [`research/loose-file-serve.md`](research/loose-file-serve.md) — loose-file AWC read model and seek flag.
- [`research/awc-stream-stop.md`](research/awc-stream-stop.md) — AWC block/stream behavior and bitrate limits.
- [`research/audio-analysis.md`](research/audio-analysis.md) — analyzer implementation notes (implemented).
- [`research/markers.md`](research/markers.md) — marker parser and compiled bank overlay (implemented).
- [`research/native-text-hooks.md`](research/native-text-hooks.md) — title/artist UI hooks (implemented).
- [`research/identity-ui.md`](research/identity-ui.md) — identity/duration/UI findings (implemented via hooks).

## Archive

- [`archive/README.md`](archive/README.md) — retired probe-era, roadmap and superseded design notes.
- `../probe/archive/` — ignored historical probe bundles, legacy configs and donor playlists.
