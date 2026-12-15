# Local samples

This folder is for local-only test audio. The audio and sidecars are ignored by
git; only this README is tracked.

The default set is 199 numbered copies of one royalty-free track:

```text
samples/flash_fm/1.mp3     samples/flash_fm/1.meta
...
samples/flash_fm/199.mp3   samples/flash_fm/199.meta
```

Regenerate it with:

```sh
python3 devtools/make_samples.py \
  --source samples/source/arctsound-suspense-dark-647921.mp3 \
  --count 199 \
  --out samples/flash_fm
```

Each sidecar gives the copy a unique title, artist `ArctSound`, a generic
120 BPM profile, a LOW/MEDIUM/HIGH energy curve, and intro/outro/DJ markers.
The generic profile is deliberate: it is the simplest way to tell whether the
per-track mood and beat timelines reach the animation path. Rewrite existing
sidecars without touching the audio with:

```sh
python3 devtools/update_sample_meta.py samples/flash_fm \
  --bpm 120 --intro 0.5 --outro 56.5 --energy 0,19,38 --dj 10,30
```

Use a real analyzer later for musical BPM/beat sections. To build a prepared
clone from a multi-station source tree (trim, fade, native loudness match, and
missing sidecars), run:

```sh
python3 tools/prepare_audio.py samples library-work/prepared-samples \
  --only flash_fm
```

`samples/native_ref/*.wav` is the loudness reference used by default. Provide
at least three reference WAVs so the auto target uses their median; with fewer
than three the prepare tool uses its built-in -11.5 LUFS / -1.0 dBTP default.

Build the deployable bundle with:

```sh
./scripts/build-sample-bundle.sh
```

The generated sample bundle is `library-work/sample-bundle/`; it is ignored and never committed. The clean runtime build is `dist/` (`./build.sh`), also ignored and generated on demand.

## Native reference

`samples/native_ref/<leaf>/` holds local analysis copies of real native songs.
They are never shipped. A reference contains the extracted `.awc`, a decoded
`.wav`, an `.mp3`, the sidecar `.meta` (with `markers.beat_sections` and the
expanded `markers.beats`), a raw `.native.json`, and a family-86/166
`.config.json`.

Regenerate one with:

```sh
python3 devtools/extract_native_reference.py \
  --awc samples/native_ref/go_easy/go_easy.awc \
  --leaf go_easy --out samples/native_ref/go_easy \
  --title "Go Easy" --artist "Dua Lipa"

python3 devtools/dump_native_config.py \
  --family86 stock/family86.bin --family166 stock/family166.bin \
  --bank-name GO_EASY --station 0x89290e4e \
  --out samples/native_ref/go_easy/go_easy.config.json
```

The native `BEAT` record value is a section beat count, not a per-beat pulse.
See `docs/song-meta.md` for the measured construction and the consumer math.
