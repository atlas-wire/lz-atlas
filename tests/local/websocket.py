import base64
import hashlib
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import socketserver
import struct
import sys
import threading
import time
import urllib.request
from pathlib import Path

http, directory = sys.argv[1:]
root = Path(directory)

def rpc(path, body):
    request = urllib.request.Request(http + path, json.dumps(body).encode(), {"Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=5) as response:
        return json.load(response)

class WebSocket(socketserver.StreamRequestHandler):
    def receive(self):
        head = self.rfile.read(2)
        if len(head) != 2:
            raise EOFError
        length = head[1] & 127
        if length == 126:
            length = struct.unpack("!H", self.rfile.read(2))[0]
        elif length == 127:
            length = struct.unpack("!Q", self.rfile.read(8))[0]
        assert head[1] & 128 and length <= 65536
        mask = self.rfile.read(4)
        payload = self.rfile.read(length)
        if head[0] & 15 == 8:
            raise EOFError
        return json.loads(bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def send(self, value):
        payload = json.dumps(value).encode()
        length = len(payload)
        header = bytes([129, length]) if length < 126 else bytes([129, 126]) + struct.pack("!H", length)
        self.wfile.write(header + payload)

    def handle(self):
        path = self.rfile.readline().split()[1]
        headers = {}
        while True:
            line = self.rfile.readline()
            if line == b"\r\n":
                break
            key, value = line.split(b":", 1)
            headers[key.lower()] = value.strip()
        key = headers[b"sec-websocket-key"]
        accept = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest())
        self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")
        try:
            if path == b"/seq/ws":
                handshake = self.receive()
                rpc("/fixture/handshake", handshake)
                while True:
                    request = self.receive()
                    if (root / "pause-order").exists():
                        (root / "order-in-flight").touch()
                        until = time.monotonic() + 5
                        while (root / "pause-order").exists() and time.monotonic() < until:
                            time.sleep(0.005)
                    reply = rpc("/seq/tx", request)
                    if (root / "drop-ws-reply").exists():
                        (root / "drop-ws-reply").unlink()
                        return
                    self.send(reply)
            else:
                assert path == b"/account/ws"
                subs = [self.receive(), self.receive()]
                assert [s["params"]["stream"] for s in subs] == ["orders","account"]
                resumed = "afterReportNo" in subs[0]["params"]
                if resumed:
                    assert [s["params"]["afterReportNo"] for s in subs] == ["8", "2"]
                for sub in subs:
                    self.send({"jsonrpc":"2.0","id":sub["id"],"result":{"subscriptionId":str(sub["id"])}})
                def report(kind, seq, no, snapshot):
                    self.send({"jsonrpc":"2.0", "method":"stream."+kind, "params":{"seq":str(seq), "snapshot":snapshot,"data":{"reportNo":str(no)}}})
                if resumed:
                    report("orders", 1, 9, False)
                else:
                    report("orders", 1, 8, True)
                    report("account", 1, 2, True)
                    report("orders", 3, 10, False)
        except (EOFError, BrokenPipeError, ConnectionResetError):
            pass

class Server(socketserver.ThreadingTCPServer):
    daemon_threads = True

class DelayedHttp(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    lock = threading.Lock()
    active = maximum = connections = requests = 0

    def setup(self):
        super().setup()
        with self.lock:
            DelayedHttp.connections += 1

    def log_message(self, *_args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        with self.lock:
            DelayedHttp.active += 1
            DelayedHttp.maximum = max(self.active, self.maximum)
            DelayedHttp.requests += 1
        try:
            time.sleep(0.320)
            reply = json.dumps(rpc(self.path, body)).encode()
            if body["method"] == "atlas.sendRawTransaction":
                with self.lock:
                    (root / "cold.json").write_text(json.dumps(dict(requests=self.requests, overlap=self.maximum, connections=self.connections)))
            self.send_response(200)
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)
        finally:
            with self.lock:
                DelayedHttp.active -= 1

with Server(("127.0.0.1", 0), WebSocket) as server, ThreadingHTTPServer(("127.0.0.1", 0), DelayedHttp) as delayed:
    threading.Thread(target=delayed.serve_forever, daemon=True).start()
    print(server.server_address[1], delayed.server_address[1], flush=True)
    server.serve_forever()
