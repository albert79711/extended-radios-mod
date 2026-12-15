# Documentation index

Start with the root [`README.md`](../README.md). Use
[`library/music/README.md`](../library/music/README.md) for the music folder,
[`runtime/README.md`](../runtime/README.md) for the DLL source and build, and
[`development.md`](development.md) for the repository layout and build
pipeline.

## Current

- [`development.md`](development.md) — repository layout, build/release pipeline, and contribution checks.

- [`known-issues.md`](known-issues.md) — current bugs and open investigations.
- [`roadmap.md`](roadmap.md) — current priorities only.
- [`runtime-library.md`](runtime-library.md) — how the DLL installs custom
  records, serves loose AWCs, and hooks markers and UI.
- [`song-meta.md`](song-meta.md) — `.meta` sidecar schema, batch input, and marker mapping.

## Reference and analysis

- [`modding-reference.md`](modding-reference.md) — RVAs, structures, hash namespaces, and AWC format.
- [`host-voice.md`](host-voice.md) — host/DJ mixing and premixed stations.
- [`identity-chain.md`](identity-chain.md) — station/wrapper/slot/provider record chain and cloning.
- [`disasm-scheduler.md`](disasm-scheduler.md) — scheduler selection path analysis.
- [`disasm-trackmap.md`](disasm-trackmap.md) — track map, registry, and metadata lookup analysis.
- [`radio-catalog.md`](radio-catalog.md) — generated station and song catalog.
- [`research/club-venue-audio.md`](research/club-venue-audio.md) — hidden venue/club station model and family-86 pointer-identity fix (resolved).

## Active research notes

- [`research/exit-car-audio.md`](research/exit-car-audio.md) — investigation for known issue #2.
- [`research/awc-stream-stop.md`](research/awc-stream-stop.md) — AWC stream reader, block behavior, and bitrate limits.
- [`research/loose-file-serve.md`](research/loose-file-serve.md) — loose-file AWC read model and device-open path flag.
- [`research/audio-analysis.md`](research/audio-analysis.md) — audio analyzer pipeline, results, and caveats (implemented).
- [`research/markers.md`](research/markers.md) — marker parser, metadata source, beat consumer, and bank overlay (implemented).
- [`research/identity-ui.md`](research/identity-ui.md) — title, artist, and duration identity findings (implemented).
- [`research/native-text-hooks.md`](research/native-text-hooks.md) — UI text hook addresses and prologues (implemented).

## Archive

- [`archive/README.md`](archive/README.md) — retired probe-era notes, old roadmaps, and superseded designs.
- [`archive/exploration.md`](archive/exploration.md) — early exploration and probe-era evidence.
- `runtime/archive/` — ignored local historical probe bundles, old configs, and donor playlists.
- [`../devtools/`](../devtools/) — developer/research scripts that are not part of the supported end-user builder.
