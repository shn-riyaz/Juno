#!/usr/bin/env python3
"""A stand-in for an OpenAI-compatible chat server, on 127.0.0.1 only, for testing Ask Juno without any real key.

  python3 tests/fake_llm.py [port]     (default 8099)

It streams a fixed answer word by word (0.15 s apart) that cites source [1], so streaming and Stop can be watched.
"""
import json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

WORDS = "The marketing department exceeded its allocation by nine percent because of the harvest campaign [1]. ".split(" ") * 3


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = json.dumps({"data": [{"id": "fake-model"}]}).encode()
        self.send_response(200); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)

    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0)); req = json.loads(self.rfile.read(n) or b"{}")
        self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.end_headers()
        try:
            for w in WORDS:
                chunk = {"choices": [{"delta": {"content": w + " "}, "index": 0}]}
                self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode()); self.wfile.flush(); time.sleep(0.15)
            self.wfile.write(b"data: [DONE]\n\n"); self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1]) if len(sys.argv) > 1 else 8099), Handler).serve_forever()
