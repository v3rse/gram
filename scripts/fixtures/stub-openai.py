#!/usr/bin/env python3
"""A tiny OpenAI-compatible Chat Completions stub for gram's live checks.

usage: stub-openai.py PORT_FILE LOG_FILE KEY

Streams `[<Tone>] ...` words so a check can see which Tone was asked for. The
passage steers it: `ERR401` answers 401, `HANG` never answers, `SLOW` streams
one word every half second. The log holds only the Tone and a verdict on the
key; never the passage or the key.
"""
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port_file, log_file, key = sys.argv[1:4]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def note(self, line):
        with open(log_file, "a") as log:
            log.write(line + "\n")

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        system = body["messages"][0]["content"]
        passage = body["messages"][1]["content"]
        tone = next(t for t in ("Concise", "Friendly", "Formal") if f" {t}." in system)
        good_key = self.headers.get("Authorization") == f"Bearer {key}"
        self.note(f"tone={tone} key={'ok' if good_key else 'bad'} stream={body.get('stream')}")
        if not good_key or passage.startswith("ERR401"):
            self.send_response(401)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.flush()
        if passage.startswith("HANG"):
            time.sleep(120)
            return
        delay = 0.5 if passage.startswith("SLOW") else 0.04
        words = f"[{tone}] the dog and receive it".split()
        if passage.startswith("SLOW"):
            words += ["and", "more"] * 4
        for index, word in enumerate(words):
            text = word if index == 0 else " " + word
            event = {"choices": [{"index": 0, "delta": {"content": text}}]}
            self.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
            self.wfile.flush()
            time.sleep(delay)
        self.wfile.write(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\n')
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
with open(port_file, "w") as handle:
    handle.write(str(server.server_address[1]))
server.serve_forever()
