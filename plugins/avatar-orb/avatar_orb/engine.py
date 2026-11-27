"""Self-authored real-time diffusion avatar engine (SD-Turbo + ReverbTTS sync).

Designed to coexist safely with loaded LLMs and ReverbTTS:
- Selects target GPU by name substring (e.g. "2070") or highest free VRAM ("auto"),
  never blindly targeting cuda:0 (PyTorch CUDA ordering != nvidia-smi PCI ordering).
- Enforces a minimum free VRAM safety guard before loading weights.
- Keeps the CLIP text encoder on CPU and runs UNet + VAE in FP16 on the target GPU
  (~1.9 GiB VRAM total), caching prompt embeddings for zero-latency morphing.
- Uses Dual-Anchor feedback + periodic noise blending so living loops shimmer
  organically without deep-frying.
"""

from __future__ import annotations

import io
import math
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageEnhance, ImageFilter

from .reverb import DEFAULT_REVERB_SOCKET, SpeechSynthesis, check_reverb_health, synthesize_reverb


VALID_MOTIONS = ("breathe", "shimmer", "float", "groove", "talk")
DEFAULT_STYLE = "vibrant stylized digital art, centered subject, clean solid dark background, crisp details"


@dataclass
class AvatarForm:
    description: str
    mood: str = "curious"
    motion: str = "breathe"
    style: str = DEFAULT_STYLE

    def full_prompt(self, extra: str = "") -> str:
        parts = [self.description.strip()]
        if self.mood.strip():
            parts.append(f"{self.mood.strip()} mood")
        if extra.strip():
            parts.append(extra.strip())
        if self.style.strip():
            parts.append(self.style.strip())
        return ", ".join(p for p in parts if p)

    def to_dict(self) -> dict[str, str]:
        return {
            "description": self.description,
            "mood": self.mood,
            "motion": self.motion,
            "style": self.style,
        }


@dataclass
class EngineConfig:
    gpu_match: str = "2070"
    model_ref: str = "stabilityai/sd-turbo"
    model_cache_dir: str = "/run/media/m/Vault/ponderer-avatar/models"
    output_dir: str = "/run/media/m/Vault/ponderer-avatar/output"
    mode: str = "burst_loop"  # "burst_loop" | "always_live"
    resolution: int = 384
    reverb_socket: str = DEFAULT_REVERB_SOCKET
    initial_form: str = "cute glowing digital monster buddy with big curious eyes"
    min_free_vram_mib: int = 2400
    enable_diffusion: bool = True
    playback_fps: int = 18


@dataclass
class _SpeechPlayback:
    started_at: float
    duration_secs: float
    envelope_fps: int
    envelope: list[float]
    text: str
    expression: str
    wav_path: str

    def level_at(self, now: float) -> tuple[bool, float]:
        elapsed = now - self.started_at
        if elapsed < 0.0 or elapsed >= self.duration_secs or not self.envelope:
            return False, 0.0
        idx = int(elapsed * self.envelope_fps)
        if idx >= len(self.envelope):
            return False, 0.0
        return True, float(self.envelope[idx])


def _pil_to_jpeg(img: Image.Image, quality: int = 86) -> bytes:
    buf = io.BytesIO()
    img.convert("RGB").save(buf, format="JPEG", quality=quality)
    return buf.getvalue()


def _pil_to_png(img: Image.Image, *, transparent: bool = False) -> bytes:
    buf = io.BytesIO()
    if not transparent:
        img.convert("RGB").save(buf, format="PNG")
        return buf.getvalue()
    rgb = img.convert("RGB")
    arr = np.asarray(rgb, dtype=np.float32)
    # Soft matte keyed from near-black backdrop + edge vignette preservation.
    luma = 0.299 * arr[:, :, 0] + 0.587 * arr[:, :, 1] + 0.114 * arr[:, :, 2]
    alpha = np.clip((luma - 14.0) / 34.0, 0.0, 1.0)
    alpha_img = Image.fromarray((alpha * 255.0).astype(np.uint8), mode="L").filter(
        ImageFilter.GaussianBlur(radius=1.2)
    )
    rgba = rgb.convert("RGBA")
    rgba.putalpha(alpha_img)
    rgba.save(buf, format="PNG")
    return buf.getvalue()


def _apply_micro_motion(
    img: Image.Image,
    *,
    motion: str,
    phase: float,
    audio_level: float = 0.0,
) -> Image.Image:
    """Apply subtle, coherent geometric + luminous motion before 1-step diffusion or playback."""
    w, h = img.size
    angle = phase * 2.0 * math.pi
    dx = 0.0
    dy = 0.0
    scale_x = 1.0
    scale_y = 1.0
    rot_deg = 0.0
    bright = 1.0

    if motion == "breathe":
        s = math.sin(angle)
        scale_y = 1.0 + 0.018 * s
        scale_x = 1.0 - 0.008 * s
        dy = -1.5 * s
    elif motion == "shimmer":
        s = math.sin(angle)
        bright = 1.0 + 0.09 * s
        scale_x = scale_y = 1.0 + 0.012 * math.cos(angle)
    elif motion == "float":
        dy = 4.5 * math.sin(angle)
        dx = 2.0 * math.sin(angle * 0.5)
        rot_deg = 1.6 * math.cos(angle)
    elif motion == "groove":
        beat = math.sin(angle * 2.0)
        sway = math.sin(angle)
        dx = 4.0 * sway
        dy = -3.5 * abs(beat)
        rot_deg = 3.2 * sway
        scale_y = 1.0 + 0.025 * beat
    elif motion == "talk":
        s = math.sin(angle)
        scale_y = 1.0 + 0.015 * s
        bright = 1.0 + 0.04 * s

    if audio_level > 0.02:
        scale_y += 0.032 * audio_level
        scale_x += 0.014 * audio_level
        bright += 0.10 * audio_level
        dy -= 2.0 * audio_level

    out = img
    if abs(scale_x - 1.0) > 1e-4 or abs(scale_y - 1.0) > 1e-4 or abs(dx) > 0.05 or abs(dy) > 0.05:
        # Affine transform centered on the image canvas (edge-clamped via dark fill).
        cx, cy = w * 0.5, h * 0.5
        a = 1.0 / scale_x
        e = 1.0 / scale_y
        c = cx - a * (cx + dx)
        f = cy - e * (cy + dy)
        out = out.transform(
            (w, h),
            Image.Transform.AFFINE,
            (a, 0.0, c, 0.0, e, f),
            resample=Image.Resampling.BICUBIC,
            fillcolor=(8, 10, 14),
        )
    if abs(rot_deg) > 0.05:
        out = out.rotate(rot_deg, resample=Image.Resampling.BICUBIC, fillcolor=(8, 10, 14))
    if abs(bright - 1.0) > 1e-3:
        out = ImageEnhance.Brightness(out).enhance(bright)
    return out


def _render_procedural_frame(
    form: AvatarForm,
    resolution: int,
    phase: float,
    audio_level: float = 0.0,
) -> Image.Image:
    """Fast zero-GPU fallback orb so tests and low-VRAM states stay alive and visual."""
    img = Image.new("RGB", (resolution, resolution), (10, 12, 18))
    draw = ImageDraw.Draw(img)
    cx = resolution * 0.5
    cy = resolution * 0.5 + math.sin(phase * 2.0 * math.pi) * (resolution * 0.025)

    # Deterministic accent color from form description + mood.
    seed = abs(hash((form.description.lower(), form.mood.lower())))
    r = 90 + (seed % 140)
    g = 90 + ((seed // 7) % 140)
    b = 120 + ((seed // 49) % 120)

    pulse = 1.0 + 0.05 * math.sin(phase * 2.0 * math.pi) + 0.14 * audio_level
    base_rad = resolution * 0.27 * pulse
    for ring in range(4, 0, -1):
        rad = base_rad * (1.0 + ring * 0.16)
        fade = 0.12 + (4 - ring) * 0.08
        col = (int(r * fade), int(g * fade), int(b * fade))
        draw.ellipse((cx - rad, cy - rad, cx + rad, cy + rad), fill=col)

    draw.ellipse(
        (cx - base_rad, cy - base_rad, cx + base_rad, cy + base_rad),
        fill=(r, g, b),
        outline=(min(255, r + 55), min(255, g + 55), min(255, b + 55)),
        width=max(2, resolution // 96),
    )

    # Expressive glowing eyes + audio-reactive mouth arc.
    eye_y = cy - base_rad * 0.18
    eye_dx = base_rad * 0.34
    eye_r = max(3, int(base_rad * 0.13))
    for sign in (-1.0, 1.0):
        ex = cx + sign * eye_dx
        draw.ellipse((ex - eye_r, eye_y - eye_r, ex + eye_r, eye_y + eye_r), fill=(245, 250, 255))
        draw.ellipse(
            (ex - eye_r * 0.45, eye_y - eye_r * 0.45, ex + eye_r * 0.45, eye_y + eye_r * 0.45),
            fill=(18, 22, 32),
        )

    mouth_w = base_rad * 0.34
    mouth_h = max(3.0, base_rad * (0.08 + 0.34 * audio_level))
    mouth_y = cy + base_rad * 0.24
    draw.ellipse(
        (cx - mouth_w, mouth_y - mouth_h, cx + mouth_w, mouth_y + mouth_h),
        fill=(24, 18, 30),
        outline=(240, 245, 255),
        width=max(1, resolution // 128),
    )
    return img.filter(ImageFilter.SMOOTH)


class _SDTurboBackend:
    """Lean FP16 SD-Turbo runner: CPU CLIP text encoder + GPU UNet & VAE."""

    def __init__(self, cfg: EngineConfig) -> None:
        self.cfg = cfg
        self.device_index: int = -1
        self.device_name: str = ""
        self.device_str: str = "cpu"
        self.dtype: Any = None
        self.tokenizer: Any = None
        self.text_encoder: Any = None
        self.unet: Any = None
        self.vae: Any = None
        self.scheduler: Any = None
        self.loaded: bool = False
        self.load_error: str | None = None
        self._embed_cache: dict[str, Any] = {}
        self._torch: Any = None
        self._base_noise_a: Any = None
        self._base_noise_b: Any = None
        self._noise_res: int = 0

    def _select_device(self, torch: Any) -> tuple[int, str, float, float]:
        if not torch.cuda.is_available():
            raise RuntimeError("CUDA is not available")
        count = torch.cuda.device_count()
        candidates: list[tuple[int, str, float, float]] = []
        for idx in range(count):
            name = torch.cuda.get_device_name(idx)
            free_b, total_b = torch.cuda.mem_get_info(idx)
            candidates.append((idx, name, free_b / (1024**2), total_b / (1024**2)))

        match = (self.cfg.gpu_match or "auto").strip().lower()
        chosen: tuple[int, str, float, float] | None = None
        if match and match != "auto":
            matched = [c for c in candidates if match in c[1].lower()]
            if matched:
                chosen = max(matched, key=lambda c: c[2])
        if chosen is None:
            chosen = max(candidates, key=lambda c: c[2])

        idx, name, free_mib, total_mib = chosen
        if free_mib < float(self.cfg.min_free_vram_mib):
            summary = ", ".join(f"cuda:{i} {n} ({f:.0f} MiB free)" for i, n, f, _ in candidates)
            raise RuntimeError(
                f"Selected GPU cuda:{idx} ({name}) has only {free_mib:.0f} MiB free, "
                f"below safety guard min_free_vram_mib={self.cfg.min_free_vram_mib}. "
                f"Available GPUs: {summary}"
            )
        return idx, name, free_mib, total_mib

    def load(self) -> None:
        if self.loaded:
            return
        import torch
        from diffusers import AutoencoderKL, EulerAncestralDiscreteScheduler, UNet2DConditionModel
        from transformers import CLIPTextModel, CLIPTokenizer

        self._torch = torch
        idx, name, _free_mib, _total_mib = self._select_device(torch)
        self.device_index = idx
        self.device_name = name
        self.device_str = f"cuda:{idx}"
        self.dtype = torch.float16

        cache_dir = Path(self.cfg.model_cache_dir)
        cache_dir.mkdir(parents=True, exist_ok=True)
        model_ref = self.cfg.model_ref

        # Load tokenizer + CLIP text encoder on CPU (0 MiB VRAM!).
        self.tokenizer = CLIPTokenizer.from_pretrained(
            model_ref, subfolder="tokenizer", cache_dir=str(cache_dir)
        )
        self.text_encoder = CLIPTextModel.from_pretrained(
            model_ref,
            subfolder="text_encoder",
            torch_dtype=torch.float32,
            cache_dir=str(cache_dir),
        ).to("cpu")
        self.text_encoder.eval()

        # Load UNet + VAE in FP16 on target GPU only.
        try:
            self.unet = UNet2DConditionModel.from_pretrained(
                model_ref,
                subfolder="unet",
                torch_dtype=torch.float16,
                variant="fp16",
                cache_dir=str(cache_dir),
            )
        except Exception:
            self.unet = UNet2DConditionModel.from_pretrained(
                model_ref,
                subfolder="unet",
                torch_dtype=torch.float16,
                cache_dir=str(cache_dir),
            )
        self.unet.to(self.device_str)
        self.unet.eval()
        if hasattr(self.unet, "set_attention_slice"):
            self.unet.set_attention_slice("auto")

        try:
            self.vae = AutoencoderKL.from_pretrained(
                model_ref,
                subfolder="vae",
                torch_dtype=torch.float16,
                variant="fp16",
                cache_dir=str(cache_dir),
            )
        except Exception:
            self.vae = AutoencoderKL.from_pretrained(
                model_ref,
                subfolder="vae",
                torch_dtype=torch.float16,
                cache_dir=str(cache_dir),
            )
        self.vae.to(self.device_str)
        self.vae.eval()
        if hasattr(self.vae, "enable_slicing"):
            self.vae.enable_slicing()

        self.scheduler = EulerAncestralDiscreteScheduler.from_pretrained(
            model_ref,
            subfolder="scheduler",
            cache_dir=str(cache_dir),
        )
        if hasattr(self.scheduler.config, "timestep_spacing"):
            self.scheduler = EulerAncestralDiscreteScheduler.from_config(
                self.scheduler.config,
                timestep_spacing="trailing",
            )

        self.loaded = True
        self.load_error = None

    def vram_info(self) -> dict[str, Any]:
        if not self.loaded or self._torch is None or self.device_index < 0:
            return {"loaded": False, "error": self.load_error}
        torch = self._torch
        free_b, total_b = torch.cuda.mem_get_info(self.device_index)
        alloc_b = torch.cuda.memory_allocated(self.device_index)
        reserved_b = torch.cuda.memory_reserved(self.device_index)
        return {
            "loaded": True,
            "device": self.device_str,
            "gpu_name": self.device_name,
            "allocated_mib": round(alloc_b / (1024**2), 1),
            "reserved_mib": round(reserved_b / (1024**2), 1),
            "free_mib": round(free_b / (1024**2), 1),
            "total_mib": round(total_b / (1024**2), 1),
        }

    def encode_prompt(self, prompt: str) -> Any:
        cached = self._embed_cache.get(prompt)
        if cached is not None:
            return cached
        torch = self._torch
        tokens = self.tokenizer(
            prompt,
            padding="max_length",
            max_length=self.tokenizer.model_max_length,
            truncation=True,
            return_tensors="pt",
        )
        with torch.no_grad():
            embeds = self.text_encoder(tokens.input_ids)[0]
        embeds_gpu = embeds.to(device=self.device_str, dtype=self.dtype)
        # Keep bounded cache so long sessions never accumulate embeddings.
        if len(self._embed_cache) > 64:
            oldest = next(iter(self._embed_cache))
            self._embed_cache.pop(oldest, None)
        self._embed_cache[prompt] = embeds_gpu
        return embeds_gpu

    def _ensure_periodic_noise(self, resolution: int) -> None:
        torch = self._torch
        if self._noise_res == resolution and self._base_noise_a is not None:
            return
        lat_h = max(8, resolution // 8)
        lat_w = max(8, resolution // 8)
        gen_a = torch.Generator(device=self.device_str).manual_seed(1337)
        gen_b = torch.Generator(device=self.device_str).manual_seed(4242)
        self._base_noise_a = torch.randn(
            (1, 4, lat_h, lat_w), generator=gen_a, device=self.device_str, dtype=self.dtype
        )
        self._base_noise_b = torch.randn(
            (1, 4, lat_h, lat_w), generator=gen_b, device=self.device_str, dtype=self.dtype
        )
        self._noise_res = resolution

    def _periodic_noise(self, resolution: int, phase: float) -> Any:
        self._ensure_periodic_noise(resolution)
        theta = phase * 2.0 * math.pi
        return math.cos(theta) * self._base_noise_a + math.sin(theta) * self._base_noise_b

    def _pil_to_latents(self, img: Image.Image, resolution: int) -> Any:
        torch = self._torch
        resized = img.convert("RGB").resize((resolution, resolution), Image.Resampling.BICUBIC)
        arr = np.asarray(resized, dtype=np.float32) / 127.5 - 1.0
        tensor = torch.from_numpy(arr).permute(2, 0, 1).unsqueeze(0).to(self.device_str, dtype=self.dtype)
        with torch.no_grad():
            dist = self.vae.encode(tensor).latent_dist
            latents = dist.mean * self.vae.config.scaling_factor
        return latents

    def _latents_to_pil(self, latents: Any) -> Image.Image:
        torch = self._torch
        with torch.no_grad():
            scaled = latents / self.vae.config.scaling_factor
            decoded = self.vae.decode(scaled).sample
        decoded = (decoded / 2.0 + 0.5).clamp(0.0, 1.0)
        arr = (decoded[0].permute(1, 2, 0).float().cpu().numpy() * 255.0).round().astype(np.uint8)
        return Image.fromarray(arr, mode="RGB")

    def generate_txt2img(
        self,
        prompt_embeds: Any,
        *,
        resolution: int,
        steps: int = 3,
        seed: int = 77,
    ) -> Image.Image:
        torch = self._torch
        lat_h = max(8, resolution // 8)
        lat_w = max(8, resolution // 8)
        gen = torch.Generator(device=self.device_str).manual_seed(seed)
        self.scheduler.set_timesteps(steps, device=self.device_str)
        timesteps = self.scheduler.timesteps
        latents = (
            torch.randn((1, 4, lat_h, lat_w), generator=gen, device=self.device_str, dtype=self.dtype)
            * self.scheduler.init_noise_sigma
        )
        with torch.no_grad():
            for t in timesteps:
                latent_in = self.scheduler.scale_model_input(latents, t)
                noise_pred = self.unet(latent_in, t, encoder_hidden_states=prompt_embeds).sample
                latents = self.scheduler.step(noise_pred, t, latents).prev_sample
        return self._latents_to_pil(latents)

    def generate_img2img_step(
        self,
        init_img: Image.Image,
        prompt_embeds: Any,
        *,
        resolution: int,
        strength: float = 0.35,
        phase: float = 0.0,
        steps: int = 1,
    ) -> Image.Image:
        """Fast 1-to-2 step SD-Turbo img2img using cached prompt embeddings & periodic noise."""
        torch = self._torch
        # Map strength into SD-Turbo's 4-step noise schedule so 1-step img2img stays crisp.
        base_steps = max(2, int(round(steps / max(0.15, min(0.95, strength)))))
        base_steps = min(base_steps, 6)
        self.scheduler.set_timesteps(base_steps, device=self.device_str)
        use_steps = max(1, min(steps, len(self.scheduler.timesteps)))
        timesteps = self.scheduler.timesteps[-use_steps:]

        init_latents = self._pil_to_latents(init_img, resolution)
        noise = self._periodic_noise(resolution, phase)
        latents = self.scheduler.add_noise(init_latents, noise, timesteps[:1])

        with torch.no_grad():
            for t in timesteps:
                latent_in = self.scheduler.scale_model_input(latents, t)
                noise_pred = self.unet(latent_in, t, encoder_hidden_states=prompt_embeds).sample
                latents = self.scheduler.step(noise_pred, t, latents).prev_sample
        return self._latents_to_pil(latents)

    def unload(self) -> None:
        self._embed_cache.clear()
        self.unet = None
        self.vae = None
        self.text_encoder = None
        self.tokenizer = None
        self.scheduler = None
        self._base_noise_a = None
        self._base_noise_b = None
        self.loaded = False
        if self._torch is not None and self._torch.cuda.is_available():
            try:
                self._torch.cuda.empty_cache()
            except Exception:
                pass


class AvatarEngine:
    """Thread-safe living avatar generator + ReverbTTS synchronized animator."""

    def __init__(self, config: EngineConfig | None = None) -> None:
        self.cfg = config or EngineConfig()
        self._lock = threading.RLock()
        self._cond = threading.Condition(self._lock)
        self._stop_event = threading.Event()
        self._worker_thread: threading.Thread | None = None

        self._form = AvatarForm(description=self.cfg.initial_form)
        self._pending_form: AvatarForm | None = None
        self._form_version: int = 1
        self._seed_counter: int = 101

        self._backend = _SDTurboBackend(self.cfg)
        self._backend_kind: str = "procedural"

        # Current visual state
        init_img = _render_procedural_frame(self._form, self.cfg.resolution, 0.0, 0.0)
        self._anchor_img: Image.Image = init_img
        self._speak_anchor_img: Image.Image = init_img
        self._loop_frames: list[Image.Image] = [init_img]
        self._speak_loop_frames: list[Image.Image] = [init_img]
        self._current_img: Image.Image = init_img
        self._current_jpeg: bytes = _pil_to_jpeg(init_img)
        self._frame_id: int = 1
        self._phase: float = 0.0
        self._prompt_embeds: Any = None

        # Speech state
        self._speech: _SpeechPlayback | None = None
        self._audio_level: float = 0.0
        self._speaking: bool = False

        # Telemetry
        self._diffusion_fps: float = 0.0
        self._last_morph_ms: float = 0.0
        self._last_tts_ms: float = 0.0
        self._last_error: str | None = None
        self._started: bool = False

    def start(self) -> None:
        with self._lock:
            if self._started:
                return
            self._stop_event.clear()
            self._started = True
            self._pending_form = self._form
            self._worker_thread = threading.Thread(
                target=self._run_loop, name="avatar-orb-engine", daemon=True
            )
            self._worker_thread.start()

    def stop(self) -> None:
        self._stop_event.set()
        with self._cond:
            self._cond.notify_all()
        worker = self._worker_thread
        if worker is not None and worker.is_alive():
            worker.join(timeout=4.0)
        self._worker_thread = None
        with self._lock:
            self._started = False
            self._backend.unload()

    def reconfigure(self, config: EngineConfig) -> None:
        restart_diffusion = (
            config.gpu_match != self.cfg.gpu_match
            or config.model_ref != self.cfg.model_ref
            or config.model_cache_dir != self.cfg.model_cache_dir
            or config.enable_diffusion != self.cfg.enable_diffusion
        )
        res_changed = config.resolution != self.cfg.resolution
        with self._cond:
            self.cfg = config
            if restart_diffusion:
                self._backend.unload()
                self._backend = _SDTurboBackend(config)
                self._prompt_embeds = None
                self._backend_kind = "procedural"
                self._pending_form = self._form
            elif res_changed:
                self._pending_form = self._form
            self._cond.notify_all()

    def ensure_diffusion_loaded(self) -> bool:
        if not self.cfg.enable_diffusion:
            return False
        if self._backend.loaded:
            self._backend_kind = "sd-turbo"
            return True
        try:
            self._backend.load()
            self._backend_kind = "sd-turbo"
            self._last_error = None
            return True
        except Exception as exc:
            self._backend.load_error = str(exc)
            self._last_error = f"Diffusion unavailable (using procedural fallback): {exc}"
            self._backend_kind = "procedural"
            return False

    def set_form(
        self,
        description: str,
        *,
        mood: str = "curious",
        motion: str = "breathe",
        style: str = DEFAULT_STYLE,
        wait_for_anchor: bool = True,
        timeout_secs: float = 25.0,
    ) -> dict[str, Any]:
        cleaned_desc = description.strip()
        if not cleaned_desc:
            raise ValueError("Avatar form description cannot be empty")
        norm_motion = motion.strip().lower() if motion else "breathe"
        if norm_motion not in VALID_MOTIONS:
            norm_motion = "breathe"
        new_form = AvatarForm(
            description=cleaned_desc,
            mood=(mood or "curious").strip(),
            motion=norm_motion,
            style=(style or DEFAULT_STYLE).strip(),
        )

        # If worker isn't running (e.g., synchronous unit call / benchmark), run transition directly.
        if not self._started:
            self._transition_to_form(new_form)
            return self.state_dict()

        with self._cond:
            self._form_version += 1
            target_version = self._form_version
            self._pending_form = new_form
            self._cond.notify_all()

        if wait_for_anchor:
            deadline = time.monotonic() + timeout_secs
            with self._cond:
                while (
                    self._pending_form is not None
                    and self._form_version == target_version
                    and not self._stop_event.is_set()
                ):
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        break
                    self._cond.wait(timeout=min(0.25, remaining))

        return self.state_dict()

    def speak(
        self,
        text: str,
        *,
        speed: float = 1.0,
        expression: str = "",
    ) -> dict[str, Any]:
        t0 = time.perf_counter()
        synthesis: SpeechSynthesis = synthesize_reverb(
            text,
            speed=speed,
            socket_path=self.cfg.reverb_socket,
            envelope_fps=20,
        )
        tts_ms = (time.perf_counter() - t0) * 1000.0

        out_dir = Path(self.cfg.output_dir)
        out_dir.mkdir(parents=True, exist_ok=True)
        stamp = int(time.time() * 1000)
        wav_path = out_dir / f"avatar_voice_{stamp}.wav"
        wav_path.write_bytes(synthesis.wav_bytes)

        now = time.monotonic()
        playback = _SpeechPlayback(
            started_at=now,
            duration_secs=synthesis.duration_secs,
            envelope_fps=synthesis.envelope_fps,
            envelope=synthesis.envelope,
            text=text.strip(),
            expression=expression.strip(),
            wav_path=str(wav_path),
        )
        with self._cond:
            self._speech = playback
            self._speaking = True
            self._last_tts_ms = round(tts_ms, 1)
            self._cond.notify_all()

        return {
            "wav_path": str(wav_path),
            "duration_secs": round(synthesis.duration_secs, 3),
            "sample_rate": synthesis.sample_rate,
            "tts_ms": round(tts_ms, 1),
            "envelope_frames": len(synthesis.envelope),
            "expression": playback.expression,
        }

    def save_snapshot(self, label: str = "avatar") -> str:
        out_dir = Path(self.cfg.output_dir)
        out_dir.mkdir(parents=True, exist_ok=True)
        safe = "".join(c if c.isalnum() or c in "-_" else "_" for c in label)[:32] or "avatar"
        path = out_dir / f"{safe}_{int(time.time() * 1000)}.png"
        with self._lock:
            img = self._current_img.copy()
        img.save(path, format="PNG")
        return str(path)

    def get_frame_jpeg(self) -> tuple[int, bytes]:
        with self._lock:
            return self._frame_id, self._current_jpeg

    def get_frame_png(self, *, transparent: bool = False) -> tuple[int, bytes]:
        with self._lock:
            fid = self._frame_id
            img = self._current_img.copy()
        return fid, _pil_to_png(img, transparent=transparent)

    def state_dict(self) -> dict[str, Any]:
        with self._lock:
            now = time.monotonic()
            speaking = False
            audio_level = 0.0
            if self._speech is not None:
                speaking, audio_level = self._speech.level_at(now)
            return {
                "form": self._form.to_dict(),
                "backend": self._backend_kind,
                "mode": self.cfg.mode,
                "resolution": self.cfg.resolution,
                "frame_id": self._frame_id,
                "speaking": speaking,
                "audio_level": round(audio_level, 3),
                "diffusion_fps": round(self._diffusion_fps, 2),
                "last_morph_ms": round(self._last_morph_ms, 1),
                "last_tts_ms": round(self._last_tts_ms, 1),
                "gpu": self._backend.vram_info(),
                "last_error": self._last_error,
            }

    def status_dict(self) -> dict[str, Any]:
        state = self.state_dict()
        state["reverb_tts"] = check_reverb_health(self.cfg.reverb_socket)
        return state

    # ------------------------------------------------------------------
    # Internal generation & playback worker
    # ------------------------------------------------------------------

    def _publish_frame(self, img: Image.Image, *, audio_level: float = 0.0, speaking: bool = False) -> None:
        jpeg = _pil_to_jpeg(img)
        with self._lock:
            self._current_img = img
            self._current_jpeg = jpeg
            self._frame_id += 1
            self._audio_level = audio_level
            self._speaking = speaking

    def _transition_to_form(self, target: AvatarForm) -> None:
        t_start = time.perf_counter()
        res = int(self.cfg.resolution)
        has_gpu = self.ensure_diffusion_loaded()

        if not has_gpu:
            # Smooth procedural crossfade morph + 12-frame loop.
            with self._lock:
                prev_img = self._current_img.copy()
            new_anchor = _render_procedural_frame(target, res, 0.0, 0.0)
            for step in range(1, 7):
                alpha = step / 6.0
                blended = Image.blend(prev_img.resize((res, res)), new_anchor, alpha)
                self._publish_frame(blended)
                time.sleep(0.025)
            loop = [_render_procedural_frame(target, res, i / 12.0, 0.0) for i in range(12)]
            speak_loop = [_render_procedural_frame(target, res, i / 12.0, 0.85) for i in range(12)]
            with self._lock:
                self._form = target
                self._anchor_img = new_anchor
                self._speak_anchor_img = speak_loop[0]
                self._loop_frames = loop
                self._speak_loop_frames = speak_loop
                self._last_morph_ms = (time.perf_counter() - t_start) * 1000.0
            return

        # Real SD-Turbo morph on target GPU!
        with self._lock:
            prev_img = self._current_img.copy()
            old_embeds = self._prompt_embeds
            self._seed_counter += 17
            seed = self._seed_counter

        new_prompt = target.full_prompt()
        new_embeds = self._backend.encode_prompt(new_prompt)
        speak_prompt = target.full_prompt(extra="speaking expressively, mouth open, bright lively energy")
        speak_embeds = self._backend.encode_prompt(speak_prompt)

        # 1) Generate clean new anchor keyframe at SD-Turbo's native 512px (4 steps, ~400ms),
        #    then downsample cleanly to stream resolution so faces & characters stay razor sharp.
        t_gen = time.perf_counter()
        anchor_res = max(512, res)
        new_anchor_hi = self._backend.generate_txt2img(
            new_embeds, resolution=anchor_res, steps=4, seed=seed
        )
        new_anchor = (
            new_anchor_hi
            if anchor_res == res
            else new_anchor_hi.resize((res, res), Image.Resampling.LANCZOS)
        )

        # 2) Generate live latent+embedding morph frames (old form -> new form).
        morph_steps = 6
        cur = prev_img.resize((res, res), Image.Resampling.BICUBIC)
        step_times: list[float] = []
        if old_embeds is not None:
            for idx in range(1, morph_steps + 1):
                if self._stop_event.is_set():
                    return
                frac = idx / float(morph_steps)
                # Interpolate CLIP prompt embeddings directly + progressive pull to new anchor.
                interp_embeds = (1.0 - frac) * old_embeds + frac * new_embeds
                blended_in = Image.blend(cur, new_anchor, 0.18 + 0.42 * frac)
                t0 = time.perf_counter()
                cur = self._backend.generate_img2img_step(
                    blended_in,
                    interp_embeds,
                    resolution=res,
                    strength=0.45,
                    phase=frac,
                    steps=1,
                )
                step_times.append(time.perf_counter() - t0)
                self._publish_frame(cur)
        else:
            self._publish_frame(new_anchor)

        # 3) Generate speaking-open anchor derived from the rest anchor (keeps identity locked!).
        speak_anchor = self._backend.generate_img2img_step(
            new_anchor,
            speak_embeds,
            resolution=res,
            strength=0.42,
            phase=0.25,
            steps=1,
        )

        # 4) In burst_loop mode, pre-bake a seamless 10-frame living loop so idle costs 0% GPU.
        loop_frames: list[Image.Image] = [new_anchor]
        speak_loop_frames: list[Image.Image] = [speak_anchor]
        if self.cfg.mode == "burst_loop":
            n_loop = 10
            loop_frames = []
            speak_loop_frames = []
            prev_loop = new_anchor
            for i in range(n_loop):
                if self._stop_event.is_set():
                    return
                phase = i / float(n_loop)
                warped = _apply_micro_motion(new_anchor, motion=target.motion, phase=phase, audio_level=0.0)
                # Dual-anchor blend: 74% crisp warped anchor + 26% previous loop frame.
                guided = Image.blend(warped, prev_loop, 0.26)
                t0 = time.perf_counter()
                frame = self._backend.generate_img2img_step(
                    guided,
                    new_embeds,
                    resolution=res,
                    strength=0.28,
                    phase=phase,
                    steps=1,
                )
                step_times.append(time.perf_counter() - t0)
                loop_frames.append(frame)
                # Speaking variant blends open-mouth anchor cleanly with each motion phase.
                speak_warped = _apply_micro_motion(speak_anchor, motion=target.motion, phase=phase, audio_level=0.75)
                speak_loop_frames.append(Image.blend(frame, speak_warped, 0.72))
                prev_loop = frame
                if i == 0:
                    self._publish_frame(frame)

        fps_est = 1.0 / (sum(step_times) / len(step_times)) if step_times else self._diffusion_fps
        morph_ms = (time.perf_counter() - t_start) * 1000.0
        with self._lock:
            self._form = target
            self._prompt_embeds = new_embeds
            self._anchor_img = new_anchor
            self._speak_anchor_img = speak_anchor
            self._loop_frames = loop_frames
            self._speak_loop_frames = speak_loop_frames
            self._diffusion_fps = fps_est
            self._last_morph_ms = morph_ms
            self._last_error = None
            _ = t_gen

    def _run_loop(self) -> None:
        frame_interval = 1.0 / float(max(6, self.cfg.playback_fps))
        loop_idx = 0
        while not self._stop_event.is_set():
            pending: AvatarForm | None = None
            with self._cond:
                pending = self._pending_form
            if pending is not None:
                try:
                    self._transition_to_form(pending)
                except Exception as exc:
                    with self._lock:
                        self._last_error = str(exc)
                finally:
                    with self._cond:
                        if self._pending_form == pending:
                            self._pending_form = None
                        self._cond.notify_all()
                loop_idx = 0
                continue

            now = time.monotonic()
            with self._lock:
                speech = self._speech
                mode = self.cfg.mode
                form = self._form
                res = int(self.cfg.resolution)
                anchor = self._anchor_img
                speak_anchor = self._speak_anchor_img
                prev_img = self._current_img
                loop_frames = self._loop_frames
                speak_frames = self._speak_loop_frames
                prompt_embeds = self._prompt_embeds
                has_gpu = self._backend.loaded and self._backend_kind == "sd-turbo"

            speaking = False
            audio_level = 0.0
            if speech is not None:
                speaking, audio_level = speech.level_at(now)
                if not speaking and (now - speech.started_at) >= speech.duration_secs:
                    with self._lock:
                        if self._speech is speech:
                            self._speech = None

            self._phase = (self._phase + 0.055) % 1.0

            if mode == "always_live" and has_gpu and prompt_embeds is not None:
                # Continuous 1-step Dual-Anchor SD-Turbo streaming!
                base_anchor = Image.blend(anchor, speak_anchor, min(0.85, audio_level)) if speaking else anchor
                warped = _apply_micro_motion(
                    base_anchor,
                    motion="talk" if speaking else form.motion,
                    phase=self._phase,
                    audio_level=audio_level,
                )
                guided = Image.blend(warped, prev_img.resize((res, res)), 0.28)
                t0 = time.perf_counter()
                try:
                    out = self._backend.generate_img2img_step(
                        guided,
                        prompt_embeds,
                        resolution=res,
                        strength=0.28 + 0.12 * audio_level,
                        phase=self._phase,
                        steps=1,
                    )
                    dt = max(1e-4, time.perf_counter() - t0)
                    with self._lock:
                        self._diffusion_fps = 0.7 * self._diffusion_fps + 0.3 * (1.0 / dt) if self._diffusion_fps > 0 else (1.0 / dt)
                    self._publish_frame(out, audio_level=audio_level, speaking=speaking)
                except Exception as exc:
                    with self._lock:
                        self._last_error = str(exc)
                    time.sleep(0.25)
            else:
                # Zero-GPU playback of pre-baked living loop + real-time audio-reactive modulation!
                n = max(1, len(loop_frames))
                base = loop_frames[loop_idx % n]
                loop_idx = (loop_idx + 1) % n
                if speaking and audio_level > 0.03:
                    sp = speak_frames[loop_idx % max(1, len(speak_frames))]
                    blended = Image.blend(base, sp, min(0.92, audio_level * 0.95))
                    frame = _apply_micro_motion(blended, motion="talk", phase=self._phase, audio_level=audio_level)
                else:
                    frame = base
                self._publish_frame(frame, audio_level=audio_level, speaking=speaking)
                self._stop_event.wait(timeout=frame_interval)
