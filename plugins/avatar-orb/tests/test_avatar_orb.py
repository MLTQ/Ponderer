"""Offline conformance, engine, ReverbTTS envelope, and HTTP stream tests for Avatar-Orb."""

from __future__ import annotations

import io
import json
import math
import struct
import tempfile
import unittest
import urllib.request
import wave
from pathlib import Path
from unittest.mock import patch

from ponderer_plugin_sdk import PromptSlot
from ponderer_plugin_sdk.testing import FakeHost, PluginConformanceMixin

from avatar_orb.plugin import AvatarOrbPlugin
from avatar_orb.reverb import SpeechSynthesis, extract_wav_envelope


def _make_test_wav(duration_secs: float = 0.5, sample_rate: int = 16000) -> bytes:
    n_samples = int(duration_secs * sample_rate)
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        frames = bytearray()
        for i in range(n_samples):
            t = i / float(sample_rate)
            # First half loud 440Hz tone, second half quiet so envelope visibly drops.
            amp = 0.7 if t < duration_secs * 0.5 else 0.05
            sample = int(max(-1.0, min(1.0, amp * math.sin(2.0 * math.pi * 440.0 * t))) * 32767.0)
            frames.extend(struct.pack("<h", sample))
        wf.writeframes(bytes(frames))
    return buf.getvalue()


class AvatarOrbTests(PluginConformanceMixin, unittest.TestCase):
    def setUp(self) -> None:
        self._plugins: list[AvatarOrbPlugin] = []

    def tearDown(self) -> None:
        for plugin in self._plugins:
            plugin.shutdown()

    def make_plugin(self) -> AvatarOrbPlugin:
        plugin = AvatarOrbPlugin(enable_diffusion=False, start_http_server=False)
        self._plugins.append(plugin)
        return plugin

    def test_extract_wav_envelope_tracks_loud_to_quiet(self) -> None:
        wav_bytes = _make_test_wav(duration_secs=0.5, sample_rate=16000)
        sr, dur, env = extract_wav_envelope(wav_bytes, fps=20)
        self.assertEqual(sr, 16000)
        self.assertAlmostEqual(dur, 0.5, places=2)
        self.assertGreaterEqual(len(env), 9)
        self.assertGreater(max(env[:4]), 0.8)
        self.assertLess(min(env[-3:]), 0.35)

    def test_disabled_plugin_returns_clear_error_and_no_prompts(self) -> None:
        plugin = self.make_plugin()
        host = FakeHost(plugin)
        host.handshake()
        host.configure({"enabled": False})

        self.assertEqual(host.prompt(PromptSlot.ENGAGED_INSTRUCTIONS), [])
        self.assertEqual(host.prompt(PromptSlot.AMBIENT_INSTRUCTIONS), [])

        res = host.invoke_tool("avatar_set_form", {"description": "crystal ball"})
        self.assertEqual(res["kind"], "error")

    def test_set_form_and_http_stream_endpoints(self) -> None:
        with tempfile.TemporaryDirectory() as tmpdir:
            plugin = AvatarOrbPlugin(enable_diffusion=False, start_http_server=True)
            self._plugins.append(plugin)
            host = FakeHost(plugin)
            host.handshake()
            host.configure(
                {
                    "enabled": True,
                    "stream_bind": "127.0.0.1:0",
                    "output_dir": tmpdir,
                    "resolution": "160",
                }
            )

            prompts = host.prompt(PromptSlot.ENGAGED_INSTRUCTIONS)
            self.assertEqual(len(prompts), 1)
            self.assertIn("avatar_set_form", prompts[0]["text"])

            res = host.invoke_tool(
                "avatar_set_form",
                {
                    "description": "anime girl physicist with glowing equations",
                    "mood": "excited",
                    "motion": "shimmer",
                },
            )
            self.assertEqual(res["kind"], "json")
            data = res["data"]
            self.assertTrue(data["ok"])
            self.assertEqual(data["state"]["form"]["motion"], "shimmer")
            self.assertEqual(data["state"]["backend"], "procedural")
            base_url = data["stream_url"]
            self.assertIsNotNone(base_url)

            # Verify durable state recorded the chosen form.
            self.assertEqual(
                plugin.state["current_form"]["description"],
                "anime girl physicist with glowing equations",
            )

            # Verify HTTP endpoints serve valid JSON, JPEG, and RGBA PNG.
            with urllib.request.urlopen(f"{base_url}/health", timeout=3.0) as resp:
                health = json.loads(resp.read().decode("utf-8"))
                self.assertTrue(health["ok"])
            with urllib.request.urlopen(f"{base_url}/state", timeout=3.0) as resp:
                state = json.loads(resp.read().decode("utf-8"))
                self.assertEqual(state["form"]["mood"], "excited")
            with urllib.request.urlopen(f"{base_url}/frame.jpg", timeout=3.0) as resp:
                jpeg = resp.read()
                self.assertTrue(jpeg.startswith(b"\xff\xd8"))
            with urllib.request.urlopen(f"{base_url}/frame.png?transparent=1", timeout=3.0) as resp:
                png = resp.read()
                self.assertTrue(png.startswith(b"\x89PNG\r\n\x1a\n"))

    def test_speak_writes_wav_and_emits_autoplay_media(self) -> None:
        wav_bytes = _make_test_wav(duration_secs=0.4)
        fake_synth = SpeechSynthesis(
            wav_bytes=wav_bytes,
            sample_rate=16000,
            duration_secs=0.4,
            envelope_fps=20,
            envelope=[0.9, 0.8, 0.7, 0.6, 0.2, 0.1, 0.1, 0.0],
        )
        with tempfile.TemporaryDirectory() as tmpdir:
            plugin = self.make_plugin()
            host = FakeHost(plugin)
            host.handshake()
            host.configure({"enabled": True, "output_dir": tmpdir, "auto_play_generated_media": True})

            with patch("avatar_orb.engine.synthesize_reverb", return_value=fake_synth):
                res = host.invoke_tool(
                    "avatar_speak",
                    {"text": "Hello from the crystal orb!", "speed": 1.05, "expression": "smiling"},
                )

            self.assertEqual(res["kind"], "json")
            data = res["data"]
            self.assertTrue(data["ok"])
            media = data["media"]
            self.assertEqual(len(media), 1)
            self.assertEqual(media[0]["media_kind"], "audio")
            self.assertTrue(media[0]["auto_play"])
            wav_path = Path(media[0]["path"])
            self.assertTrue(wav_path.exists())
            self.assertGreater(wav_path.stat().st_size, 100)


if __name__ == "__main__":
    unittest.main()
