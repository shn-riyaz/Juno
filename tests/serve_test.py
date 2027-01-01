#!/usr/bin/env python3
"""Drives `juno-rs serve` like the Mac app does, against a scratch data folder (never the real one).

  JUNO_HOME=/tmp/scratch python3 tests/serve_test.py [path/to/juno-rs]

Needs an index of tests/make_testfiles.py's files. Checks: keyword results come before meaning results, a cancelled
search says nothing more, indexing reports progress and a final state, and no llama-server is left after quit or
after the process is killed with -9.
"""
import json, os, queue, signal, subprocess, sys, threading, time

home = os.environ.get("JUNO_HOME", "")
if not home.startswith(("/tmp/", "/private/tmp/", "/var/folders/")):
    sys.exit("set JUNO_HOME to a scratch folder under /tmp")
binary = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), "..", "rust", "target", "debug", "juno-rs")


def servers():
    out = subprocess.run(["pgrep", "-f", "llama-server"], capture_output=True, text=True).stdout.split()
    return [p for p in out if p != str(os.getpid())]


class Serve:
    def __init__(self):
        self.p = subprocess.Popen([binary, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        self.lines = queue.Queue()
        threading.Thread(target=lambda: [self.lines.put(json.loads(l)) for l in self.p.stdout], daemon=True).start()
        assert self.next()["type"] == "ready"

    def send(self, **m):
        self.p.stdin.write(json.dumps(m) + "\n")
        self.p.stdin.flush()

    def next(self, timeout=120):
        return self.lines.get(timeout=timeout)

    def until(self, id, kind="done", timeout=120):
        seen = []
        while True:
            m = self.next(timeout)
            seen.append(m)
            if m.get("id") == id and m["type"] == kind:
                return seen


def main():
    before = servers()
    s = Serve()
    s.send(id=1, cmd="search", query="quarterly budget", limit=5)
    got = s.until(1)
    phases = [m["phase"] for m in got if m["type"] == "results"]
    assert phases and phases[0] == "keyword", phases
    print("search phases:", phases)

    s.send(id=2, cmd="search", query="something about money owed")
    s.send(cmd="cancel", target=2)
    got = s.until(2)
    assert got[-1]["cancelled"] is True
    assert not [m for m in got if m["type"] == "results" and m["phase"] == "meaning"], "a cancelled search spoke again"
    print("cancelled search stayed quiet")

    s.send(id=3, cmd="index", force=False, background=False)
    seen = []
    while True:
        m = s.next(300)
        seen.append(m)
        if m["type"] == "indexed":
            break
    assert seen[0]["type"] == "progress" and "state" in seen[-1], seen[-1]
    print("index:", seen[-1]["state"])

    # a streamed answer (from tests/fake_llm.py on 8099, when it runs) can be stopped part-way
    if subprocess.run(["curl", "-s", "-m", "2", "http://127.0.0.1:8099/v1/models"], capture_output=True).returncode == 0:
        s.send(id=5, cmd="ask", question="How much did marketing exceed its allocation?")
        tokens = 0
        while tokens < 3:
            m = s.next()
            tokens += m.get("id") == 5 and m["type"] == "token"
        s.send(cmd="cancel", target=5)
        got = s.until(5)
        assert got[-1]["cancelled"] is True and sum(m["type"] == "token" for m in got) < 25, "Stop did not stop the answer"
        print("ask streams tokens and Stop ends it")

    s.send(cmd="quit")
    s.p.wait(30)
    time.sleep(1)
    assert servers() == before, "llama-server left after quit"
    print("quit leaves no engine")

    s = Serve()
    s.send(id=4, cmd="search", query="quarterly budget")
    s.until(4)
    time.sleep(1)
    s.p.send_signal(signal.SIGKILL)
    for _ in range(20):
        time.sleep(1)
        if servers() == before:
            break
    assert servers() == before, "llama-server left after kill -9"
    print("kill -9 leaves no engine")
    print("OK")


main()
