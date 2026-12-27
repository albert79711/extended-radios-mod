#!/usr/bin/env python3
"""Unit tests for the offline radio tools and release helpers."""
from __future__ import annotations

import importlib.util
import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import awc_mux  # noqa: E402
import build_bundle  # noqa: E402
import build_custom_resource  # noqa: E402
import radio_meta  # noqa: E402


def load_script(name: str):
    path = ROOT / "scripts" / name
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def make_family166_baseline() -> tuple[bytes, int, int]:
    """Build a minimal valid family-166 resource with one donor pair."""
    provider_key = 0xA9EF8616
    wave_key = 0xB8E3A66D
    provider = bytearray(25)
    provider[:5] = b"\x08\x0b\x00\x01\x02"
    struct.pack_into("<I", provider, 15, 215000)
    wave = bytearray(21)
    wave[:2] = b"\x0c\x00"
    struct.pack_into("<I", wave, 2, 0x12345678)
    struct.pack_into("<I", wave, 6, awc_mux.joaat("donor"))
    # The provider references wave row 0 through the listed location at +21.
    provider[21:25] = struct.pack("<I", 0)
    region = bytes(provider) + bytes(wave)
    pairs = sorted(
        [(provider_key, 0), (wave_key, len(provider))],
        key=lambda item: (item[0] & 0xFF, item[0]),
    )
    rows = [(wave_key, 2)]
    locations = sorted(
        [8 + 21, 8 + len(provider) + 13, 8 + len(provider) + 17]
    )
    out = bytearray(struct.pack("<II", 166, len(region)))
    out += region
    out += struct.pack("<I", 0)  # section size
    out += struct.pack("<I", 0)  # opaque size
    out += struct.pack("<I", len(pairs))
    for key, offset in pairs:
        out += struct.pack("<II", key, offset)
    for _ in range(3):
        out += struct.pack("<I", 0)
    out += struct.pack("<I", len(rows))
    for key, flags in rows:
        out += struct.pack("<II", key, flags)
    out += struct.pack("<I", len(locations))
    for value in locations:
        out += struct.pack("<I", value)
    return bytes(out), provider_key, wave_key


class RadioMetaTests(unittest.TestCase):
    def test_load_and_defaults(self):
        payload = {
            "defaults": {"artist": "Unknown Artist", "album": "Test"},
            "songs": [
                {
                    "name": "one",
                    "title": "One",
                    "artist": "A; B / C",
                    "duration_ms": 10000,
                    "markers": {
                        "bpm": 120.0,
                        "beat_sections": [{"at": 0.0, "beats": 4}],
                        "energy": [{"at": 1.0, "level": "HIGH"}],
                        "intro": 0.5,
                        "outro": 9.0,
                        "dj": [4.0],
                    },
                },
                {"name": "two"},
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "test.meta"
            path.write_text(json.dumps(payload), encoding="utf-8")
            songs = radio_meta.load(path)

        one = radio_meta.get(songs, "ONE")
        self.assertEqual(one.title, "One")
        self.assertEqual(one.tag_names, ["A", "B", "C"])
        self.assertEqual(one.bank_name, "ONE")
        self.assertEqual(one.beat_sections, [(0.0, 4)])
        self.assertEqual(one.energy, [("HIGH", 1.0)])
        self.assertEqual(one.intro_frame(10.0), 24000)
        self.assertEqual(one.outro_frame(10.0), 432000)
        self.assertEqual(one.dj_frames(10.0), [192000])

        two = radio_meta.get(songs, "two")
        self.assertEqual(two.title, "two")
        self.assertEqual(two.tag_names, ["UNKNOWN ARTIST"])
        self.assertEqual(two.album, "Test")

    def test_duplicate_song_name_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "test.meta"
            path.write_text(
                json.dumps({"songs": [{"name": "x"}, {"name": "x"}]}),
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                radio_meta.load(path)

    def test_beat_sections_tail_and_clamp(self):
        song = radio_meta.SongMeta(
            name="song",
            title="Song",
            artists=["ARTIST"],
            album="",
            duration_ms=10000,
            bpm=120.0,
            beats_s=[],
            beat_sections=[(0.0, 4), (2.0, 4)],
            energy=[],
            intro_s=None,
            outro_s=None,
            dj_s=[],
            source="",
        )
        self.assertEqual(
            radio_meta.beat_sections_seconds(song, 10.0),
            [(0.0, 4), (2.0, 4), (4.0, 1)],
        )
        clipped = radio_meta.SongMeta(
            **{**song.__dict__, "beat_sections": [(12.0, 4)]}
        )
        self.assertEqual(
            radio_meta.beat_sections_seconds(clipped, 10.0), [(10.0, 4)]
        )

    def test_dense_beats_and_bpm_fallback(self):
        dense = radio_meta.SongMeta(
            name="dense",
            title="Dense",
            artists=["ARTIST"],
            album="",
            duration_ms=2000,
            bpm=None,
            beats_s=[0.0, 0.5, 1.0],
            beat_sections=[],
            energy=[],
            intro_s=None,
            outro_s=None,
            dj_s=[],
            source="",
        )
        self.assertEqual(
            radio_meta.beat_sections_seconds(dense, 2.0),
            [(0.0, 3), (1.5, 1)],
        )
        fallback = radio_meta.SongMeta(
            **{**dense.__dict__, "beats_s": []}
        )
        self.assertEqual(
            radio_meta.beat_sections_seconds(fallback, 2.0),
            [(0.0, 4), (2.0, 1)],
        )

    def test_template_is_valid(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "template.meta"
            path.write_text(json.dumps(radio_meta.template()), encoding="utf-8")
            songs = radio_meta.load(path)
        self.assertIn("song1", songs)


class AwcMuxTests(unittest.TestCase):
    def test_joaat_marker_tags(self):
        self.assertEqual(awc_mux.TAG_TRACKID, 0xA6D93246)
        self.assertEqual(awc_mux.TAG_BEAT, 0xE89AE78C)
        self.assertEqual(awc_mux.TAG_INTRO, 0xDA8F5F53)
        self.assertEqual(awc_mux.TAG_OUTRO, 0x5D40B28D)

    def test_song_markers_layout(self):
        markers = awc_mux.song_markers(
            48000,
            track_id=9900001,
            intro_frames=100,
            outro_frames=47000,
            energy=[("LOW", 0), ("HIGH", 24000)],
            beat_sections=[(0, 4)],
            dj=[12000],
        )
        records = []
        for at in range(0, len(markers), 16):
            tag, value, position, reserved = struct.unpack_from(
                "<IfII", markers, at
            )
            records.append((tag, value, position, reserved))
        self.assertEqual(len(records), 7)
        self.assertEqual([record[2] for record in records], sorted(record[2] for record in records))
        beats = [record for record in records if record[0] == awc_mux.TAG_BEAT]
        self.assertEqual(len(beats), 1)
        self.assertAlmostEqual(beats[0][1], 4.0)
        self.assertEqual(beats[0][2], 0)
        track = [record for record in records if record[0] == awc_mux.TAG_TRACKID]
        self.assertAlmostEqual(track[0][1], 9900001.0)
        with self.assertRaises(ValueError):
            awc_mux.song_markers(48000, energy=[("LOUD", 0)])

    def test_packet_frames(self):
        self.assertEqual(awc_mux.packet_frames(b""), 0)
        self.assertEqual(awc_mux.packet_frames(b"\x00"), 480)
        self.assertEqual(awc_mux.packet_frames(b"\xf8"), 960)
        self.assertEqual(awc_mux.packet_frames(b"\x03\x05"), 2400)

    def test_awc_roundtrip_and_payload_order(self):
        packets = [b"\xf8" + b"\0" * 9, b"\xf8" + b"\0" * 11]
        markers = awc_mux.song_markers(
            1920,
            track_id=123,
            energy=[("LOW", 0)],
            beat_sections=[(0, 4)],
        )
        extra = (0x11, 0x22, 0x33)
        blob = awc_mux.build_music_awc(
            "testsong",
            packets,
            2,
            markers=markers,
            extra=extra,
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "testsong.awc"
            path.write_bytes(blob)
            channels, read_packets, read_markers, read_extra = awc_mux.read_stock_awc(
                str(path), 0
            )
        self.assertEqual(channels, 2)
        self.assertEqual(read_packets, packets)
        self.assertEqual(read_markers, markers)
        self.assertEqual(read_extra, extra)

        flags, streams = struct.unpack_from("<II", blob, 4)
        header_size = struct.unpack_from("<I", blob, 12)[0]
        pos = 16 + (4 if flags & 0x400000 else 0)
        if flags & 0x10000:
            pos += 2 * streams
        if flags & 0x200000:
            pos += 4 * (streams + 1)
        info_at = pos
        pos += 4 * streams
        tag_count = sum(
            struct.unpack_from("<I", blob, info_at + 4 * i)[0] >> 29
            for i in range(streams)
        )
        tags = {}
        for i in range(tag_count):
            word = struct.unpack_from("<Q", blob, pos + 8 * i)[0]
            tags[word >> 56] = (word & 0x0FFFFFFF, (word >> 28) & 0x0FFFFFFF)
        self.assertLess(tags[awc_mux.TAG_BLOCKS][0], tags[awc_mux.TAG_DESCRIPTOR][0])
        self.assertLess(tags[awc_mux.TAG_DESCRIPTOR][0], tags[awc_mux.TAG_MARKERS][0])
        self.assertLess(tags[awc_mux.TAG_MARKERS][0], tags[awc_mux.TAG_DATA][0])
        self.assertLessEqual(tags[awc_mux.TAG_DATA][0] + tags[awc_mux.TAG_DATA][1], len(blob))


class NativeResourceTests(unittest.TestCase):
    def test_family166_builder(self):
        baseline, donor_provider, donor_wave = make_family166_baseline()
        parsed = build_custom_resource.Family166(baseline)
        self.assertEqual(parsed.record(donor_provider)[1], 25)
        self.assertEqual(parsed.record(donor_wave)[1], 21)
        self.assertEqual(parsed.reference(8 + 21), (donor_wave, 2))

        provider_key = 0x11111111
        wave_key = 0x22222222
        out, info = build_custom_resource.build_family166(
            baseline,
            "newsong",
            123456,
            donor_provider,
            provider_key,
            wave_key,
            stream_name_id=0x40000001,
        )
        result = build_custom_resource.Family166(out)
        provider_at, provider_len = result.record(provider_key)
        self.assertEqual(provider_len, 25)
        self.assertEqual(struct.unpack_from("<I", out, provider_at + 15)[0], 123456)
        self.assertEqual(result.reference(provider_at + 21), (wave_key, 2))
        wave_at, wave_len = result.record(wave_key)
        self.assertEqual(wave_len, 21)
        self.assertEqual(struct.unpack_from("<I", out, wave_at + 2)[0], 0x40000001)
        self.assertEqual(struct.unpack_from("<I", out, wave_at + 6)[0], awc_mux.joaat("newsong"))
        self.assertEqual(info["stream_name_id"], "0x40000001")
        self.assertEqual(
            len(result.pairs),
            4,
        )
        self.assertEqual(
            [key for key, _ in result.pairs],
            sorted((key for key, _ in result.pairs), key=lambda key: (key & 0xFF, key)),
        )
        self.assertGreater(result.size, parsed.size)
        self.assertGreaterEqual(len(out), 8 + result.size)

    def test_compiled_markers(self):
        raw = awc_mux.markers_blob(
            [(awc_mux.TAG_TRACKID, 99.0, 0), (awc_mux.TAG_BEAT, 4.0, 1234)]
        )
        compiled = build_bundle._compiled_markers(raw)
        self.assertEqual(compiled[:16], raw[:16])
        tag, value, position, beats = struct.unpack_from("<4I", compiled, 16)
        self.assertEqual(tag, awc_mux.TAG_BEAT)
        self.assertEqual(value, 0)
        self.assertEqual(position, 1234)
        self.assertEqual(beats, 4)

    def test_bundle_helpers(self):
        self.assertEqual(build_bundle.sanitize_leaf("Café Del Mar!"), "cafe_del_mar")
        self.assertEqual(build_bundle.sanitize_leaf("!!!"), "song")
        self.assertEqual(build_bundle.station_slug("Flash FM"), "flash_fm")
        stations = build_bundle.load_station_map(None)
        self.assertEqual(stations["flash_fm"]["hash"], "0x89290e4e")
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / "small.exe").write_bytes(b"MZ" + b"\0" * 8)
            (folder / "largest.exe").write_bytes(b"MZ" + b"\0" * 20)
            (folder / "notes.txt").write_bytes(b"\0" * 100)
            self.assertEqual(build_bundle.find_title_executable(folder).name, "largest.exe")
            (folder / "largest.exe").unlink()
            (folder / "small.exe").unlink()
            self.assertIsNone(build_bundle.find_title_executable(folder))


class ReleaseScriptTests(unittest.TestCase):
    def setUp(self):
        self.script = load_script("build-release.py")

    def test_github_coordinates_from_env(self):
        env = {
            "GITHUB_API_URL": "https://api.github.example/",
            "GITHUB_REPOSITORY": "owner/repo.git",
        }
        with mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(
                self.script.github_coordinates(),
                ("https://api.github.example", "owner/repo"),
            )
            self.assertEqual(
                self.script.github_upload_base("https://api.github.example"),
                "https://api.github.example",
            )
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertEqual(
                self.script.github_upload_base("https://api.github.com"),
                "https://uploads.github.com",
            )

    def test_github_coordinates_from_remote(self):
        for remote in (
            "git@github.com:owner/repo.git",
            "https://github.com/owner/repo.git",
            "ssh://git@github.com/owner/repo",
        ):
            with self.subTest(remote=remote):
                with mock.patch.dict(os.environ, {}, clear=True):
                    with mock.patch.object(self.script, "git_output", return_value=remote):
                        self.assertEqual(
                            self.script.github_coordinates(),
                            ("https://api.github.com", "owner/repo"),
                        )

    def test_invalid_coordinates(self):
        with mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "bad"}, clear=True):
            with self.assertRaises(SystemExit):
                self.script.github_coordinates()

    def test_forgejo_coordinates_and_backend_detection(self):
        env = {
            "FORGEJO_URL": "https://forgejo.example/",
            "FORGEJO_REPO": "owner/repo.git",
        }
        with mock.patch.dict(os.environ, env, clear=True):
            with mock.patch.object(
                self.script,
                "git_output",
                return_value="ssh://git@ssh.forgejo.example/owner/repo.git",
            ):
                self.assertEqual(
                    self.script.detect_backend("auto"),
                    "forgejo",
                )
            self.assertEqual(
                self.script.forgejo_coordinates(),
                ("https://forgejo.example", "owner/repo"),
            )
        with mock.patch.dict(os.environ, {}, clear=True):
            with mock.patch.object(
                self.script,
                "git_output",
                return_value="ssh://git@ssh.forgejo.example/owner/repo.git",
            ):
                self.assertEqual(
                    self.script.detect_backend("auto"),
                    "forgejo",
                )
                self.assertEqual(
                    self.script.forgejo_coordinates(),
                    ("https://git.forgejo.example", "owner/repo"),
                )
            self.assertEqual(self.script.detect_backend("github"), "github")
            self.assertEqual(self.script.detect_backend("forgejo"), "forgejo")

    def test_publish_release_uses_github_endpoints(self):
        requests = []

        def fake_api_json(method, url, token, payload=None, allow_not_found=False):
            requests.append((method, url))
            if method == "GET":
                return None
            return {"id": 7, "html_url": "https://github.com/owner/repo/releases/tag/v1"}

        uploaded = []

        def fake_upload(url, token, path):
            uploaded.append(url)
            return {"browser_download_url": "https://example.invalid/asset.zip"}

        def fake_api_request(method, url, token, **kwargs):
            requests.append((method, url))
            return b""

        with tempfile.TemporaryDirectory() as tmp:
            asset = Path(tmp) / "asset.zip"
            asset.write_bytes(b"zip")
            with mock.patch.dict(os.environ, {}, clear=True):
                with mock.patch.object(self.script, "api_json", side_effect=fake_api_json):
                    with mock.patch.object(
                        self.script, "api_request", side_effect=fake_api_request
                    ):
                        with mock.patch.object(
                            self.script, "upload_asset", side_effect=fake_upload
                        ):
                            with mock.patch.object(
                                self.script, "git_output", return_value="abc123"
                            ):
                                self.script.publish_release(
                                    "https://api.github.com",
                                    "owner/repo",
                                    "token",
                                    "1.0.0",
                                    "v1.0.0",
                                    [asset],
                                    None,
                                )
        self.assertIn(
            ("POST", "https://api.github.com/repos/owner/repo/releases"),
            requests,
        )
        self.assertEqual(len(uploaded), 1)
        self.assertTrue(
            uploaded[0].startswith(
                "https://uploads.github.com/repos/owner/repo/releases/7/assets?"
            )
        )
        self.assertIn("name=asset.zip", uploaded[0])

    def test_publish_forgejo_release_uses_forgejo_endpoints(self):
        requests = []

        def fake_api_json(method, url, token, payload=None, allow_not_found=False):
            requests.append((method, url))
            if method == "GET":
                return None
            return {"id": 9, "html_url": "https://git.example/owner/repo/releases/tag/v1"}

        uploaded = []

        def fake_upload(url, token, path):
            uploaded.append(url)
            return {"browser_download_url": "https://git.example/asset.zip"}

        def fake_api_request(method, url, token, **kwargs):
            requests.append((method, url))
            return b""

        with tempfile.TemporaryDirectory() as tmp:
            asset = Path(tmp) / "asset.zip"
            asset.write_bytes(b"zip")
            with mock.patch.dict(os.environ, {}, clear=True):
                with mock.patch.object(
                    self.script, "forgejo_api_json", side_effect=fake_api_json
                ):
                    with mock.patch.object(
                        self.script, "forgejo_api_request", side_effect=fake_api_request
                    ):
                        with mock.patch.object(
                            self.script, "forgejo_upload_asset", side_effect=fake_upload
                        ):
                            with mock.patch.object(
                                self.script, "git_output", return_value="abc123"
                            ):
                                self.script.publish_forgejo_release(
                                    "https://git.example",
                                    "owner/repo",
                                    "token",
                                    "1.0.0",
                                    "v1.0.0",
                                    [asset],
                                    None,
                                )
        self.assertIn(
            ("POST", "https://git.example/api/v1/repos/owner/repo/releases"),
            requests,
        )
        self.assertEqual(len(uploaded), 1)
        self.assertTrue(
            uploaded[0].startswith(
                "https://git.example/api/v1/repos/owner/repo/releases/9/assets?"
            )
        )
        self.assertIn("name=asset.zip", uploaded[0])


if __name__ == "__main__":
    unittest.main()
