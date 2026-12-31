"""Private, offline model probe. No daemon, Accessibility or editor required."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import time

from scenarios import PASSAGE, check_passage

# ModelFile::pinned and TARGET_RUNTIMES in provider/local/assets.rs.
MODELS = {
    "balanced": ("f6d5376be1ed", "Qwen3.5-2B", 1280835840,
                 "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223"),
    "fast": ("6ab461498e20", "Qwen3.5-0.8B", 532517120,
             "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517"),
}
RUNTIME = Path("runtime/llama-b12867-macos-arm64")
PROMPT = ("Fix all typos, punctuation and grammatical mistakes in the text, including misused homophones like "
          "their/they're, were/where, your/you're, its/it's and to/too. Make only necessary changes. "
          "Do not rephrase. Keep names, numbers, links, code and Markdown unchanged. "
          "Return only the corrected text.")


class Blocked(Exception):
    """Only fixed, public-safe messages belong in results.json."""


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(chunk)
    return sha.hexdigest()


def manifest(root):
    files, links = {}, {}
    for entry in root.rglob("*"):
        key = entry.relative_to(root).as_posix()
        if entry.is_symlink():
            target = os.readlink(entry)
            if Path(target).is_absolute() or not entry.resolve(strict=True).is_relative_to(root.resolve()):
                raise Blocked("Runtime link leaves the fixture.")
            links[key] = target
        elif entry.is_file():
            if key != ".gram-runtime.json":
                files[key] = dict(size=entry.stat().st_size, sha256=digest(entry))
        elif not entry.is_dir():
            raise Blocked("Unexpected runtime entry.")
    if "llama-server" not in files or not os.access(root / "llama-server", os.X_OK):
        raise Blocked("Missing executable llama-server.")
    return dict(files=files, symlinks=links)


def stage(destination, tier):
    raw = os.environ.get("GRAM_ACCEPTANCE_REWRITE_DIR", "")
    if not Path(raw).is_absolute():
        raise Blocked("Set GRAM_ACCEPTANCE_REWRITE_DIR to an absolute, trusted test fixture.")
    if not Path(raw).is_dir():
        raise Blocked("Trusted test fixture directory missing.")
    source = Path(raw).resolve(strict=True)
    revision, name, size, expected = MODELS[tier]
    relative = Path("models") / revision / (name + "-Q4_K_M.gguf")
    for item in (relative, RUNTIME):
        if (source / item).resolve() != source / item:
            raise Blocked("Redirected model or runtime directory.")
    weights = destination / relative
    if not (source / relative).is_file() or (source / relative).stat().st_size != size:
        raise Blocked("Missing model or wrong model size.")
    weights.parent.mkdir(parents=True)
    shutil.copyfile(source / relative, weights)
    if digest(weights) != expected:
        raise Blocked("Model digest differs from the catalog.")
    runtime = destination / RUNTIME
    if not (source / RUNTIME).is_dir():
        raise Blocked("Missing Apple Silicon runtime directory.")
    shutil.copytree(source / RUNTIME, runtime, symlinks=True)
    index = runtime / ".gram-runtime.json"
    if index.is_symlink() or not index.is_file():
        raise Blocked("Missing regular runtime manifest.")
    installed = json.loads(index.read_bytes())
    installed.setdefault("symlinks", {})
    if manifest(runtime) != installed:
        raise Blocked("Runtime differs from its installation manifest.")
    return weights, runtime / "llama-server"


def request(path, body=None):
    # Connect only to this Unix socket. Never fall back to a TCP connection.
    with socket.socket(socket.AF_UNIX) as sock:
        # Hosted CPU-only runners can exceed the desktop request deadline.
        sock.settimeout(180 if body else 2)
        sock.connect(str(path))
        data = json.dumps(body).encode() if body else b""
        method = "POST /v1/chat/completions" if body else "GET /health"
        headers = (f"{method} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n"
                   f"Content-Type: application/json\r\nContent-Length: {len(data)}\r\n\r\n")
        sock.sendall(headers.encode() + data)
        with http.client.HTTPResponse(sock) as response:
            response.begin()
            if response.status != 200:
                return None
            return json.loads(response.read(65536))


def probe(command, env, weights, server, tier, evidence):
    path = Path(env["HOME"]) / "probe.sock"
    args = [*command, "__supervise-llama", str(os.getpid()), "--", server,
            "--model", weights, "--host", path, "--no-webui", "--no-mmproj",
            "--ctx-size", "16384", "--parallel", "1", "--threads", "6",
            "--threads-batch", "6", "--gpu-layers", "999", "--reasoning", "off",
            "--cache-prompt", "--cache-ram", "0"]
    with subprocess.Popen(args, env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL) as child:
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                if child.poll() is not None:
                    raise Blocked("Model supervisor exited before readiness.")
                try:
                    if (request(path) or {}).get("status") == "ok":
                        break
                except (FileNotFoundError, ConnectionRefusedError, TimeoutError):
                    pass
                time.sleep(0.2)
            else:
                raise Blocked("Model server did not become ready.")
            evidence["ready"] = True
            parts = []
            evidence["replies"] = parts
            for paragraph in PASSAGE.split("\n\n"):
                reply = request(path, dict(model=MODELS[tier][1], temperature=0, max_tokens=256,
                                           messages=[dict(role="system", content=PROMPT),
                                                     dict(role="user", content=paragraph)]))
                if not reply or reply["choices"][0]["finish_reason"] != "stop":
                    raise Blocked("Missing or incomplete model response.")
                parts.append(reply["choices"][0]["message"]["content"])
            evidence["matches_passage"] = check_passage("\n\n".join(parts))
        finally:
            child.stdin.close()  # The Gram supervisor watches this pipe.
            try:
                child.wait(timeout=6)
            except subprocess.TimeoutExpired:
                child.kill()
                raise Blocked("Model supervisor did not stop cleanly.")
