"""Client for the local ReverbTTS Unix-domain-socket service + speech envelope analysis."""

from __future__ import annotations

import http.client
import io
import json
import math
import socket
import wave
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import numpy as np


DEFAULT_REVERB_SOCKET = "/run/user/1000/reverb-tts/tts.sock"
MAX_TEXT_CHARS = 400


class _UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, socket_path: str, timeout: float = 30.0) -> None:
        super().__init__("localhost", timeout=timeout)
        self._socket_path = socket_path

    def connect(self) -> None:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        sock.connect(self._socket_path)
        self.sock = sock


@dataclass(frozen=True)
class SpeechSynthesis:
    wav_bytes: bytes
    sample_rate: int
    duration_secs: float
    envelope_fps: int
    envelope: list[float]  # normalized 0.0..1.0 RMS energy per frame


def check_reverb_health(socket_path: str = DEFAULT_REVERB_SOCKET, timeout: float = 3.0) -> dict[str, Any]:
    path = Path(socket_path)
    if not path.exists():
        return {"available": False, "error": f"ReverbTTS socket not found: {socket_path}"}
    conn = _UnixHTTPConnection(socket_path, timeout=timeout)
    try:
        conn.request("GET", "/health")
        resp = conn.getresponse()
        body = resp.read().decode("utf-8", errors="replace")
        if resp.status != 200:
            return {"available": False, "status": resp.status, "error": body}
        data = json.loads(body)
        data["available"] = True
        return data
    except OSError as exc:
        return {"available": False, "error": str(exc)}
    finally:
        conn.close()


def synthesize_reverb(
    text: str,
    *,
    speed: float = 1.0,
    socket_path: str = DEFAULT_REVERB_SOCKET,
    envelope_fps: int = 20,
    timeout: float = 30.0,
) -> SpeechSynthesis:
    cleaned = text.strip()
    if not cleaned:
        raise ValueError("Spoken text cannot be empty")
    if len(cleaned) > MAX_TEXT_CHARS:
        cleaned = cleaned[: MAX_TEXT_CHARS - 1].rstrip() + "…"
    clamped_speed = max(0.7, min(1.5, float(speed)))

    payload = json.dumps({"text": cleaned, "speed": clamped_speed}).encode("utf-8")
    conn = _UnixHTTPConnection(socket_path, timeout=timeout)
    try:
        conn.request(
            "POST",
            "/synthesize",
            body=payload,
            headers={"Content-Type": "application/json", "Content-Length": str(len(payload))},
        )
        resp = conn.getresponse()
        wav_bytes = resp.read()
        if resp.status != 200:
            detail = wav_bytes.decode("utf-8", errors="replace")[:300]
            raise RuntimeError(f"ReverbTTS returned HTTP {resp.status}: {detail}")
    finally:
        conn.close()

    sample_rate, duration_secs, envelope = extract_wav_envelope(wav_bytes, fps=envelope_fps)
    return SpeechSynthesis(
        wav_bytes=wav_bytes,
        sample_rate=sample_rate,
        duration_secs=duration_secs,
        envelope_fps=envelope_fps,
        envelope=envelope,
    )


def extract_wav_envelope(wav_bytes: bytes, *, fps: int = 20) -> tuple[int, float, list[float]]:
    """Compute a normalized 0..1 per-frame RMS amplitude envelope from PCM_16 WAV bytes."""
    with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
        sample_rate = wf.getframerate()
        n_channels = wf.getnchannels()
        sampwidth = wf.getsampwidth()
        n_frames = wf.getnframes()
        raw = wf.readframes(n_frames)

    if sample_rate <= 0 or n_frames == 0:
        return max(sample_rate, 16000), 0.0, [0.0]

    duration_secs = n_frames / float(sample_rate)
    if sampwidth == 2:
        samples = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
    elif sampwidth == 4:
        samples = np.frombuffer(raw, dtype=np.int32).astype(np.float32) / 2147483648.0
    else:
        samples = np.frombuffer(raw, dtype=np.uint8).astype(np.float32) / 128.0 - 1.0

    if n_channels > 1:
        samples = samples.reshape(-1, n_channels).mean(axis=1)

    hop = max(1, int(round(sample_rate / float(max(fps, 1)))))
    n_bins = max(1, int(math.ceil(len(samples) / float(hop))))
    rms_values: list[float] = []
    for idx in range(n_bins):
        chunk = samples[idx * hop : (idx + 1) * hop]
        if chunk.size == 0:
            rms_values.append(0.0)
        else:
            rms_values.append(float(np.sqrt(np.mean(chunk * chunk))))

    peak = max(rms_values) if rms_values else 0.0
    if peak > 1e-4:
        # Soft perceptual boost so quiet syllables still visibly animate.
        envelope = [round(min(1.0, math.pow(v / peak, 0.72)), 4) for v in rms_values]
    else:
        envelope = [0.0 for _ in rms_values]
    return sample_rate, duration_secs, envelope
