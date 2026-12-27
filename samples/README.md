# Local samples

This folder contains local-only test audio. Git ignores the audio and the
sidecars. Git tracks only this README.

The default set has 199 numbered copies of one royalty-free track:

```text
samples/flash_fm/1.mp3     samples/flash_fm/1.meta.json
...
samples/flash_fm/199.mp3   samples/flash_fm/199.meta.json
```

Legacy `.meta` names are also accepted by the builder.

To make the set again, run:

```sh
python3 devtools/make_samples.py \
  --source samples/source/arctsound-suspense-dark-647921.mp3 \
  --count 199 \
  --out samples/flash_fm
```

Each sidecar gives the copy a unique title, the artist `ArctSound`, a generic
120 BPM profile, a `LOW`/`MEDIUM`/`HIGH` energy curve, and intro, outro, and DJ
markers. The generic profile is intentional. It is the simplest way to test
whether the per-track mood and beat timelines reach the animation path. To
rewrite existing sidecars without audio changes, run:

```sh
python3 devtools/update_sample_meta.py samples/flash_fm \
  --bpm 120 --intro 0.5 --outro 56.5 --energy 0,19,38 --dj 10,30
```

Use a real analyzer later for musical BPM and beat sections. To make a
prepared copy from a multi-station source tree (with trim, fade, native
loudness match, and missing sidecars), run:

```sh
cargo run --manifest-path builder/Cargo.toml -p radios-cli -- prepare samples \
  library-work/prepared-samples --only flash_fm
```

`samples/native_ref/*.wav` is the default loudness reference. Supply at least
three reference WAV files. The auto target then uses their median. With fewer
than three files, the prepare tool uses its built-in -11.5 LUFS / -1.0 dBTP
default.

To build the deployable bundle, run:

```sh
./scripts/build-sample-bundle.sh
```

The generated sample bundle is `library-work/sample-bundle/`. Git ignores it
and it is never committed. The clean plugin build is in `dist/`. `./build.sh`
generates it. Git also ignores it.

## Native reference

`samples/native_ref/<leaf>/` holds local analysis copies of real native songs.
The release package does not include them. A reference has the extracted
`.awc`, a decoded `.wav`, an `.mp3`, the metadata sidecar (with
`markers.beat_sections` and the expanded `markers.beats`), a raw
`.native.json`, and a family-86/166 `.config.json`.

To make one reference again, run:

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

The native `BEAT` record value is a section beat count. It is not a per-beat
pulse. See `docs/song-meta.md` for the measured construction and the consumer
math.
