# Station artwork research

Optional research notes for adding radio station artwork to the builder sidebar
without committing or redistributing extracted game art.

## Finding the logo textures

The UI texture pool contains square station logos:

```text
<game-root>/data/ttdb/ui/ttdb_ui.ttpf
```

Also present, but without station logos:

```text
<game-root>/data/ttdb/ui/platform.ttpf
<game-root>/pack/core_restofworld/data/ttdb/ui/ttdb_ui.ttpf
<game-root>/pack/core_restofworld001/data/ttdb/ui/ttdb_ui.ttpf
<game-root>/textures.rpf      # embedded TXD textures; no station logos
<game-root>/data.rpf          # no station logos found
<game-root>/common.rpf        # no station logos found
```

The main pool is an RDS5 container with an ETPF v634 texture dictionary:
about 10,013 textures. Names are not stored; each texture is identified by a
64-bit hash.

## Texture naming and hashes

Station logos are named `radio_<station>` (see the table below) and use the
low 64 bits of MurmurHash3 x64 128-bit over the UTF-8 name (seed 0). All found
station logos are 256x256, one mip, and use:

- DXGI format 71 = `BC1_UNORM` (most stations)
- DXGI format 98 = `BC7_UNORM` (`afrobank_fm`, `gloriana_blues`, `mudclub`,
  `stockyard_fm`, `vice_city_fm`)

The external explorer used by `devtools/build_catalog.py` can list and export
these textures. Its CLI exposes a `textures` subcommand with `--pool ttdb_ui`,
`--out`, `--png`, and `--bcpack`/`--bcpack-table-file`; its Python modules
also expose `rds5.read_index` plus `texture.export_texture(..., png=True)` for
direct export by texture hash. A compatible compact BCPack table was available
with the local translation-layer tooling and was needed for some pooled chunks;
many station textures export with the default fitted profiles.

Useful matching script pattern:

```python
# Given a local explorer checkout with its hash and texture modules
# import names, rds5
idx = rds5.read_index("<game-root>/data/ttdb/ui/ttdb_ui.ttpf")
by_hash = {tex.hash: tex for tex in idx.textures}
texture_hash = names.hash64("radio_flash_fm")
tex = by_hash.get(texture_hash)
```

## Resolved station textures

| Station folder | Texture name | Hash (16 hex) | Format |
| --- | --- | --- | --- |
| `afrobank_fm` | `radio_afrobank_fm` | `a9f0c7e3951a62e2` | BC7 |
| `back_country` | `radio_back_country` | `e9165d5ef981d091` | BC1 |
| `circoloco` | `radio_circoloco` | `1e309f2c63eeb493` | BC1 |
| `cocoteo_fm` | `radio_cocoteo_fm` | `1047634647d264e3` | BC1 |
| `dirty_south_classics` | `radio_dirty_south_classics` | `2e4eface3675392e` | BC1 |
| `emotion` | `radio_emotion` | `c17c29bfcf53a50c` | BC1 |
| `flash_fm` | `radio_flash_fm` | `3deba55f48dff63c` | BC1 |
| `gloriana_blues` | `radio_gloriana_blues` | `2c53570927ddeffb` | BC7 |
| `honey_fm` | `radio_honey_fm` | `fd6bf09db2eff2d0` | BC1 |
| `kaleidoscope_fm` | `radio_kaleidoscope` | `de373e51e225568f` | BC1 |
| `la_ola` | `radio_la_ola` | `126e65a7c5022869` | BC1 |
| `leonida_jazz_radio` | `radio_leonida_jazz` | `ba05ab4c4eeb3867` | BC1 |
| `mudclub` | `radio_mudclub` | `4565e7460cd71e92` | BC7 |
| `on_u` | `radio_on_u` | `c5f0175e7adb39d0` | BC1 |
| `stockyard_fm` | `radio_stockyard_fm` | `105acb2a26a0e144` | BC7 |
| `symphony_fm` | `radio_symphony_fm` | `998ce7caf79b6b77` | BC1 |
| `the_chamber` | `radio_the_chamber` | `a5832a72153db6a1` | BC1 |
| `the_wipe` | `radio_the_wipe` | `16e5aaf4681f32fd` | BC1 |
| `v_rock` | `radio_v_rock` | `0becec32ec868791` | BC1 |
| `vcrr` | `radio_vcrr` | `d7e05effc431294a` | BC1 |
| `vice_city_fm` | `radio_vice_city_fm` | `c176ec7c3d4760fc` | BC7 |
| `wktt` | `radio_wktt` | `1f5a153c36033d58` | BC1 |
| `wwfm` | `radio_worldwide_fm` | `4359c7f4810a61c7` | BC1 |

## Stations without matching textures

No matching UI texture was found after trying `radio_<folder>`,
`radio_<name>`, and separator/case/word-order variants:

- `the_vault` (The Vault Radio) — no official published logo found in game UI
  textures; online references use fan-made art.
- `nine1nine` (Nine1Nine Club) — hidden venue; no radio-wheel logo texture.
- `hidden_jazz` (Hidden Jazz Venue) — hidden venue; no radio-wheel logo texture.

These would need a generated fallback tile (monogram/color badge) or a
user-supplied local override.

## Future runtime option

If artwork is added later, prefer local runtime extraction instead of
committing PNGs to the repository or release:

1. Read `<game-root>/data/ttdb/ui/ttdb_ui.ttpf`.
2. Resolve `radio_<folder>` hashes with MurmurHash3 x64 low 64-bit.
3. Decode RDS5 chunks (stored/zlib/BCPack), ETPF descriptors, Gfx10 tiling,
   and BC1/BC7 images.
4. Cache square PNGs under `<data>/cache/station-art/<folder>.png` and show
   them in the sidebar when present.

This requires porting texture parsing/decoding to Rust or invoking an external
decoder. It is not required for the current UI; a generated monogram tile or
optional user-provided `<data>/station-art/<folder>.png` fallback avoids
shipping game artwork and keeps the builder lightweight.

Do not commit extracted station logos to the repository or include them in
release archives.
