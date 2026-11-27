"""Lightweight threaded HTTP / MJPEG streaming server for Avatar-Orb.

Serves both local Ponderer UI polling (/state, /frame.jpg) and network streaming
(/stream.mjpeg, /frame.png?transparent=1, /) so the avatar can compute on Linux
and stream live to a Mac laptop over LAN or Tailscale.
"""

from __future__ import annotations

import json
import threading
import time
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import parse_qs, urlparse

from .engine import AvatarEngine


_VIEWER_HTML = """<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Ponderer Avatar-Orb</title>
<style>
  html, body { margin: 0; height: 100%; background: #0a0c12; color: #e6ebf5; font-family: system-ui, sans-serif; display: flex; align-items: center; justify-content: center; flex-direction: column; gap: 10px; }
  .frame-wrap { border-radius: 18px; overflow: hidden; box-shadow: 0 0 28px rgba(100,180,255,0.22); border: 2px solid rgba(130,190,255,0.28); transition: box-shadow 80ms linear, border-color 80ms linear; }
  img { display: block; width: 320px; height: 320px; object-fit: cover; }
  .meta { font-size: 13px; opacity: 0.78; max-width: 340px; text-align: center; }
</style>
</head>
<body>
  <div class="frame-wrap" id="wrap"><img src="/stream.mjpeg" alt="Ponderer Avatar"></div>
  <div class="meta" id="meta">connecting...</div>
<script>
async function poll() {
  try {
    const r = await fetch('/state');
    const s = await r.json();
    document.getElementById('meta').textContent =
      (s.form?.description || '') + ' · ' + (s.form?.mood || '') + (s.speaking ? ' · speaking' : '');
    const lvl = Number(s.audio_level || 0);
    const wrap = document.getElementById('wrap');
    wrap.style.borderColor = lvl > 0.05 ? `rgba(120, 235, 255, ${0.35 + lvl * 0.65})` : 'rgba(130,190,255,0.28)';
    wrap.style.boxShadow = `0 0 ${24 + lvl * 36}px rgba(100, 220, 255, ${0.2 + lvl * 0.45})`;
  } catch (e) {}
  setTimeout(poll, 160);
}
poll();
</script>
</body>
</html>
"""


def parse_bind_address(bind: str, default_host: str = "127.0.0.1", default_port: int = 8791) -> tuple[str, int]:
    cleaned = (bind or "").strip()
    if not cleaned:
        return default_host, default_port
    if ":" not in cleaned:
        return cleaned, default_port
    host_part, port_part = cleaned.rsplit(":", 1)
    host = host_part.strip("[]") or default_host
    try:
        port = int(port_part)
    except ValueError:
        port = default_port
    return host, port


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class AvatarStreamServer:
    """Hosts the live avatar frames and state over HTTP."""

    def __init__(self, engine: AvatarEngine, bind: str = "127.0.0.1:8791") -> None:
        self.engine = engine
        self.bind = bind
        self._server: _ReusableThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self._actual_host: str = "127.0.0.1"
        self._actual_port: int = 0

    @property
    def base_url(self) -> str:
        host = "127.0.0.1" if self._actual_host in ("0.0.0.0", "::", "") else self._actual_host
        return f"http://{host}:{self._actual_port}"

    @property
    def running(self) -> bool:
        return self._server is not None

    def start(self) -> str:
        if self._server is not None:
            return self.base_url
        host, port = parse_bind_address(self.bind)
        engine = self.engine

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: Any) -> None:
                # Never write HTTP access logs to stdout (plugin JSON-RPC uses stdout!).
                return

            def _send_json(self, payload: dict[str, Any], status: int = HTTPStatus.OK) -> None:
                body = json.dumps(payload).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def _read_json_body(self) -> dict[str, Any]:
                length = int(self.headers.get("Content-Length") or "0")
                if length <= 0 or length > 262_144:
                    return {}
                raw = self.rfile.read(length)
                data = json.loads(raw.decode("utf-8"))
                return data if isinstance(data, dict) else {}

            def do_GET(self) -> None:
                parsed = urlparse(self.path)
                path = parsed.path
                query = parse_qs(parsed.query)

                if path == "/" or path == "/index.html":
                    body = _VIEWER_HTML.encode("utf-8")
                    self.send_response(HTTPStatus.OK)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return

                if path == "/health":
                    st = engine.state_dict()
                    self._send_json(
                        {
                            "ok": True,
                            "backend": st["backend"],
                            "frame_id": st["frame_id"],
                            "resolution": st["resolution"],
                        }
                    )
                    return

                if path == "/state":
                    self._send_json(engine.state_dict())
                    return

                if path == "/status":
                    self._send_json(engine.status_dict())
                    return

                if path == "/frame.jpg":
                    fid, jpeg = engine.get_frame_jpeg()
                    self.send_response(HTTPStatus.OK)
                    self.send_header("Content-Type", "image/jpeg")
                    self.send_header("Content-Length", str(len(jpeg)))
                    self.send_header("X-Frame-Id", str(fid))
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    self.wfile.write(jpeg)
                    return

                if path == "/frame.png":
                    transparent = query.get("transparent", ["0"])[0] in ("1", "true", "yes")
                    fid, png = engine.get_frame_png(transparent=transparent)
                    self.send_response(HTTPStatus.OK)
                    self.send_header("Content-Type", "image/png")
                    self.send_header("Content-Length", str(len(png)))
                    self.send_header("X-Frame-Id", str(fid))
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    self.wfile.write(png)
                    return

                if path == "/stream.mjpeg":
                    boundary = "avatarorbframe"
                    self.send_response(HTTPStatus.OK)
                    self.send_header("Content-Type", f"multipart/x-mixed-replace; boundary={boundary}")
                    self.send_header("Cache-Control", "no-store")
                    self.end_headers()
                    last_fid = -1
                    try:
                        while True:
                            fid, jpeg = engine.get_frame_jpeg()
                            if fid != last_fid:
                                last_fid = fid
                                header = (
                                    f"--{boundary}\r\n"
                                    f"Content-Type: image/jpeg\r\n"
                                    f"Content-Length: {len(jpeg)}\r\n\r\n"
                                ).encode("ascii")
                                self.wfile.write(header)
                                self.wfile.write(jpeg)
                                self.wfile.write(b"\r\n")
                                self.wfile.flush()
                            time.sleep(0.05)
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        return

                self._send_json({"error": f"Unknown path: {path}"}, status=HTTPStatus.NOT_FOUND)

            def do_POST(self) -> None:
                parsed = urlparse(self.path)
                path = parsed.path
                try:
                    body = self._read_json_body()
                except Exception as exc:
                    self._send_json({"error": f"Invalid JSON: {exc}"}, status=HTTPStatus.BAD_REQUEST)
                    return

                if path == "/form":
                    desc = str(body.get("description") or "").strip()
                    if not desc:
                        self._send_json({"error": "description is required"}, status=HTTPStatus.BAD_REQUEST)
                        return
                    try:
                        state = engine.set_form(
                            desc,
                            mood=str(body.get("mood") or "curious"),
                            motion=str(body.get("motion") or "breathe"),
                            style=str(body.get("style") or ""),
                            wait_for_anchor=bool(body.get("wait", True)),
                        )
                        self._send_json({"ok": True, "state": state})
                    except Exception as exc:
                        self._send_json({"error": str(exc)}, status=HTTPStatus.INTERNAL_SERVER_ERROR)
                    return

                if path == "/speak":
                    text = str(body.get("text") or "").strip()
                    if not text:
                        self._send_json({"error": "text is required"}, status=HTTPStatus.BAD_REQUEST)
                        return
                    try:
                        res = engine.speak(
                            text,
                            speed=float(body.get("speed", 1.0)),
                            expression=str(body.get("expression") or ""),
                        )
                        self._send_json({"ok": True, "speech": res})
                    except Exception as exc:
                        self._send_json({"error": str(exc)}, status=HTTPStatus.INTERNAL_SERVER_ERROR)
                    return

                self._send_json({"error": f"Unknown path: {path}"}, status=HTTPStatus.NOT_FOUND)

        server = _ReusableThreadingHTTPServer((host, port), Handler)
        actual_host, actual_port = server.server_address[:2]
        self._server = server
        self._actual_host = str(actual_host)
        self._actual_port = int(actual_port)
        self._thread = threading.Thread(
            target=server.serve_forever, name="avatar-orb-http", daemon=True
        )
        self._thread.start()
        return self.base_url

    def stop(self) -> None:
        server = self._server
        self._server = None
        if server is not None:
            try:
                server.shutdown()
                server.server_close()
            except Exception:
                pass
        thread = self._thread
        self._thread = None
        if thread is not None and thread.is_alive():
            thread.join(timeout=2.0)
