"""A minimal MCP stdio client."""
import json
import queue
import subprocess
import threading


class Server:
    def __init__(self, argv, env, cwd, log):
        self.log = open(log, "wb")
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, env=env, cwd=cwd)
        self.q = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.n = 0
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "bench", "version": "1"}}, 600)
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _read(self):
        for line in self.p.stdout:
            self.q.put(line)
        self.q.put(None)

    def _send(self, m):
        self.p.stdin.write((json.dumps(m) + "\n").encode())
        self.p.stdin.flush()

    def request(self, method, params, timeout=300):
        self.n += 1
        self._send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
        while True:
            line = self.q.get(timeout=timeout)
            if line is None:
                raise RuntimeError(f"server exited during {method}")
            r = json.loads(line)
            if r.get("id") == self.n and ("result" in r or "error" in r):
                return r.get("result") or {"isError": True, "content": [{"type": "text", "text": json.dumps(r["error"])}]}

    def call(self, name, arguments, timeout=300):
        r = self.request("tools/call", {"name": name, "arguments": arguments}, timeout)
        return "".join(c.get("text", "") for c in r.get("content", [])), bool(r.get("isError"))

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=30)
        except Exception:
            self.p.kill()
        self.log.close()
