# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
"""A stand-in for the model: Ollama's /api/embed shape, made from the words of the text.

The same text gives the same 768 numbers, and texts that share words lie near each other.
It is for the end-to-end test only and says nothing about how well a real model finds.

    python3 -I e2e/stub_embed.py PORT
"""

import hashlib
import json
import math
import re
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SIZE = 768


def vector(text):
    numbers = [0.0] * SIZE
    for word in re.findall(r"[a-z0-9]+", text.lower()):
        numbers[int(hashlib.sha256(word.encode()).hexdigest(), 16) % SIZE] += 1.0
    length = math.sqrt(sum(x * x for x in numbers)) or 1.0
    return [x / length for x in numbers]


class Handler(BaseHTTPRequestHandler):
    def body(self):
        if self.headers.get("content-length"):
            return self.rfile.read(int(self.headers["content-length"]))
        data = b""
        while True:
            size = int(self.rfile.readline().strip(), 16)
            if size == 0:
                self.rfile.readline()
                return data
            data += self.rfile.read(size)
            self.rfile.readline()

    def do_POST(self):
        asked = json.loads(self.body())
        answer = json.dumps({"model": asked.get("model"), "embeddings": [vector(asked["input"])]}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)

    def log_message(self, *args):
        pass


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
