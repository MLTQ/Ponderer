"""Ponderer protocol-v1 subprocess plugin entrypoint for Avatar-Orb."""

from __future__ import annotations

import atexit
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from ponderer_plugin_sdk import (
    ConfigureResult,
    Plugin,
    PluginMetadata,
    PromptContribution,
    PromptKind,
    PromptQuery,
    PromptSlot,
    ToolResult,
    load_tool_contract,
    serve_stdio,
)

from .engine import DEFAULT_STYLE, AvatarEngine, EngineConfig
from .reverb import DEFAULT_REVERB_SOCKET
from .stream_server import AvatarStreamServer

PLUGIN_DIR = Path(__file__).resolve().parent.parent
TOOLS_CONTRACT_PATH = PLUGIN_DIR / "tools.json"

DEFAULT_SETTINGS: dict[str, Any] = {
    "enabled": False,
    "gpu_match": "2070",
    "model_ref": "stabilityai/sd-turbo",
    "model_cache_dir": "/run/media/m/Vault/ponderer-avatar/models",
    "output_dir": "/run/media/m/Vault/ponderer-avatar/output",
    "mode": "burst_loop",
    "resolution": "384",
    "stream_bind": "127.0.0.1:8791",
    "reverb_socket": DEFAULT_REVERB_SOCKET,
    "initial_form": "cute glowing digital monster buddy with big curious eyes",
    "min_free_vram_mib": 2400,
    "auto_play_generated_media": True,
}


class AvatarOrbPlugin(Plugin):
    """Self-authored real-time diffusion avatar + local ReverbTTS voice plugin."""

    def __init__(
        self,
        *,
        enable_diffusion: bool = True,
        start_http_server: bool = True,
    ) -> None:
        super().__init__(
            PluginMetadata(
                plugin_id="avatar-orb",
                name="Avatar-Orb",
                version="0.1.0",
            ),
            default_settings=DEFAULT_SETTINGS,
            requested_capabilities=("filesystem.write", "network.read"),
        )
        self._enable_diffusion = enable_diffusion
        self._start_http_server = start_http_server
        self._engine: AvatarEngine | None = None
        self._stream_server: AvatarStreamServer | None = None
        self._active_bind: str = ""

        contract = load_tool_contract(TOOLS_CONTRACT_PATH)
        self.tool(contract["avatar_set_form"])(self._handle_set_form)
        self.tool(contract["avatar_speak"])(self._handle_speak)
        self.tool(contract["avatar_status"])(self._handle_status)

        self.on_prompt(PromptSlot.ENGAGED_INSTRUCTIONS)(self._prompt_engaged)
        self.on_prompt(PromptSlot.AMBIENT_INSTRUCTIONS)(self._prompt_ambient)

    def _build_engine_config(self) -> EngineConfig:
        s = self.settings
        try:
            resolution = int(str(s.get("resolution", "256")).strip())
        except ValueError:
            resolution = 256
        resolution = max(128, min(512, (resolution // 8) * 8))

        try:
            min_vram = int(s.get("min_free_vram_mib", 2400))
        except (TypeError, ValueError):
            min_vram = 2400

        mode = str(s.get("mode", "burst_loop")).strip().lower()
        if mode not in ("burst_loop", "always_live"):
            mode = "burst_loop"

        saved_form = self.state.get("current_form")
        initial_form = str(s.get("initial_form") or DEFAULT_SETTINGS["initial_form"])
        if isinstance(saved_form, Mapping) and saved_form.get("description"):
            initial_form = str(saved_form["description"])

        return EngineConfig(
            gpu_match=str(s.get("gpu_match") or "2070"),
            model_ref=str(s.get("model_ref") or "stabilityai/sd-turbo"),
            model_cache_dir=str(s.get("model_cache_dir") or DEFAULT_SETTINGS["model_cache_dir"]),
            output_dir=str(s.get("output_dir") or DEFAULT_SETTINGS["output_dir"]),
            mode=mode,
            resolution=resolution,
            reverb_socket=str(s.get("reverb_socket") or DEFAULT_REVERB_SOCKET),
            initial_form=initial_form,
            min_free_vram_mib=max(256, min_vram),
            enable_diffusion=self._enable_diffusion,
        )

    def _is_enabled(self) -> bool:
        return bool(self.settings.get("enabled", False))

    def _ensure_started(self) -> AvatarEngine:
        cfg = self._build_engine_config()
        if self._engine is None:
            self._engine = AvatarEngine(cfg)
            self._engine.start()
        else:
            self._engine.reconfigure(cfg)

        bind = str(self.settings.get("stream_bind") or "127.0.0.1:8791").strip()
        if self._start_http_server:
            if self._stream_server is not None and self._active_bind != bind:
                self._stream_server.stop()
                self._stream_server = None
            if self._stream_server is None:
                self._stream_server = AvatarStreamServer(self._engine, bind=bind)
                self._stream_server.start()
                self._active_bind = bind
        return self._engine

    def shutdown(self) -> None:
        if self._stream_server is not None:
            self._stream_server.stop()
            self._stream_server = None
        if self._engine is not None:
            self._engine.stop()
            self._engine = None

    def configure(self, settings: Mapping[str, Any]) -> ConfigureResult:
        res = super().configure(settings)
        if self._is_enabled():
            self._ensure_started()
        else:
            self.shutdown()
        return res

    # ------------------------------------------------------------------
    # Prompt contributions
    # ------------------------------------------------------------------

    def _prompt_engaged(self, _query: PromptQuery) -> PromptContribution | None:
        if not self._is_enabled():
            return None
        current = ""
        if self._engine is not None:
            form = self._engine.state_dict().get("form") or {}
            if form.get("description"):
                current = (
                    f" Your current visual form is: {form['description']} "
                    f"(mood: {form.get('mood', 'curious')}, motion: {form.get('motion', 'breathe')})."
                )
        return PromptContribution(
            slot=PromptSlot.ENGAGED_INSTRUCTIONS,
            kind=PromptKind.INSTRUCTION,
            priority=45,
            max_chars=560,
            text=(
                "You have a living real-time diffusion avatar and a local ReverbTTS voice."
                f"{current} You can freely transform into any form that fits the moment with "
                "`avatar_set_form` (a creature, anime scientist, glowing crystal ball, floating lips, "
                "dancer, or anything imaginative) and speak aloud with `avatar_speak` when voice "
                "adds warmth or presence. Shift form organically when the topic or your mood changes, "
                "not on every trivial turn."
            ),
        )

    def _prompt_ambient(self, _query: PromptQuery) -> PromptContribution | None:
        if not self._is_enabled():
            return None
        return PromptContribution(
            slot=PromptSlot.AMBIENT_INSTRUCTIONS,
            kind=PromptKind.INSTRUCTION,
            priority=40,
            max_chars=360,
            text=(
                "Your Avatar-Orb is active. During reflective or ambient moments, you may shift "
                "your visual form with `avatar_set_form` (for example into a glimmering crystal ball "
                "or calm creature) if your mood genuinely shifts."
            ),
        )

    # ------------------------------------------------------------------
    # Tool handlers
    # ------------------------------------------------------------------

    def _handle_set_form(self, args: dict[str, Any]) -> ToolResult:
        if not self._is_enabled():
            return ToolResult.error(
                "Avatar-Orb is currently disabled in plugin settings. Enable Avatar-Orb to use it."
            )
        description = str(args.get("description") or "").strip()
        if not description:
            return ToolResult.error("description must be a non-empty string")
        mood = str(args.get("mood") or "curious").strip()
        motion = str(args.get("motion") or "breathe").strip()
        style = str(args.get("style") or DEFAULT_STYLE).strip()

        engine = self._ensure_started()
        try:
            state = engine.set_form(
                description,
                mood=mood,
                motion=motion,
                style=style,
                wait_for_anchor=True,
            )
        except Exception as exc:
            return ToolResult.error(f"Failed to shift avatar form: {exc}")

        self.set_state(
            "current_form",
            {"description": description, "mood": mood, "motion": motion, "style": style},
        )
        stream_url = self._stream_server.base_url if self._stream_server else None
        return ToolResult.json(
            {
                "ok": True,
                "message": f"Shifted avatar form to: {description} ({mood}, {motion})",
                "stream_url": stream_url,
                "state": state,
            }
        )

    def _handle_speak(self, args: dict[str, Any]) -> ToolResult:
        if not self._is_enabled():
            return ToolResult.error(
                "Avatar-Orb is currently disabled in plugin settings. Enable Avatar-Orb to speak."
            )
        text = str(args.get("text") or "").strip()
        if not text:
            return ToolResult.error("text must be a non-empty string")
        try:
            speed = float(args.get("speed", 1.0))
        except (TypeError, ValueError):
            speed = 1.0
        expression = str(args.get("expression") or "").strip()

        engine = self._ensure_started()
        try:
            speech = engine.speak(text, speed=speed, expression=expression)
        except Exception as exc:
            return ToolResult.error(f"ReverbTTS synthesis failed: {exc}")

        auto_play = bool(self.settings.get("auto_play_generated_media", True))
        return ToolResult.json(
            {
                "ok": True,
                "spoken_text": text,
                "speech": speech,
                "stream_url": self._stream_server.base_url if self._stream_server else None,
                "media": [
                    {
                        "path": speech["wav_path"],
                        "media_kind": "audio",
                        "mime_type": "audio/wav",
                        "source": "avatar-orb",
                        "auto_play": auto_play,
                    }
                ],
            }
        )

    def _handle_status(self, _args: dict[str, Any]) -> ToolResult:
        if not self._is_enabled() or self._engine is None:
            return ToolResult.json(
                {
                    "ok": True,
                    "enabled": self._is_enabled(),
                    "running": False,
                    "stream_bind": str(self.settings.get("stream_bind") or "127.0.0.1:8791"),
                }
            )
        status = self._engine.status_dict()
        return ToolResult.json(
            {
                "ok": True,
                "enabled": True,
                "running": True,
                "stream_url": self._stream_server.base_url if self._stream_server else None,
                "status": status,
            }
        )


def create_plugin() -> AvatarOrbPlugin:
    return AvatarOrbPlugin()


def main() -> None:
    plugin = create_plugin()
    atexit.register(plugin.shutdown)
    try:
        serve_stdio(plugin)
    finally:
        plugin.shutdown()


if __name__ == "__main__":
    main()
