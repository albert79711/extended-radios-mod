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
python3 tools/make_samples.py \
  --source samples/source/arctsound-suspense-dark-647921.mp3 \
  --count 199 \
  --out samples/flash_fm
```

Each sidecar gives the copy a unique title, artist `ArctSound`, 120 BPM and a
`HIGH` energy marker at 0 s. That is deliberate: it is the simplest way to tell
whether the per-track mood timeline reaches the animation path. Edit a sidecar
if you want a more natural energy curve.

Build the deployable bundle with:

```sh
./probe/build-local.sh
```

The generated bundle is `probe/dist/`; it is ignored and never committed.
