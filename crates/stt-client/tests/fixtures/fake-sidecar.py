import json
import os
import signal
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def send_json(self, body):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(body).encode())

    def do_GET(self):
        if self.path == "/health":
            self.send_json({
                "status": "ok",
                "model": "small",
                "device": "cuda",
                "compute": "float16",
                "batch_size": 8,
                "pid": os.getpid(),
                "host": os.environ["STT_HOST"],
                "port": os.environ["STT_PORT"],
            })
        elif self.path == "/plain/health":
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"ok")
        elif self.path == "/exit":
            os._exit(1)
        else:
            self.send_error(404)

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        time.sleep(0.25)
        if b'\r\n\r\nbad\r\n' in body:
            self.send_error(400)
        elif self.path == "/transcribe" and b'filename="turn.wav"' in body:
            self.send_json({
                "text": "  fake transcript  ",
                "words": [{"word": " fake", "start": 0.125, "end": 0.5}],
                "language": "en",
            })
        else:
            self.send_error(404)


def terminate(_signal, _frame):
    print("received SIGTERM", file=sys.stderr, flush=True)
    sys.exit(0)


if signal.getsignal(signal.SIGTERM) != signal.SIG_IGN:
    signal.signal(signal.SIGTERM, terminate)
server = ThreadingHTTPServer((os.environ["STT_HOST"], int(os.environ["STT_PORT"])), Handler)
for line in range(23):
    print(f"fake sidecar log {line}", flush=True)
server.serve_forever()
