#!/usr/bin/env python3
"""`plumb mcp` driven as a client drives it (JSON-RPC on stdio), on the
four-part circuit of test_cli.py: what a client with no shell and no file
tools needs from it.

  the tools there are, and the order of work said on connecting;
  a circuit and its intent given as text are written and used;
  `check_placement` says legal or not and makes no board;
  a command that outlasts `wait` answers with a job, `job_status` gives its
  report, a second call on the board is given the same job, another command
  on it is told to wait, and a job is still found after the server is
  started again; `cancel` stops one;
  the board's picture comes back as an image, and not when not wanted.

    python3 tools/test_mcp.py [path/to/plumb]     (built with --features mcp)
"""
import base64
import json
import os
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from test_cli import NET, intent  # noqa: E402

# the same circuit with a symbol named for every part: a schematic is drawn for it
SYMBOLS = NET
for ref, lib, part in (("J1", "Connector_Generic", "Conn_01x03"), ("R1", "Device", "R"), ("D1", "Device", "LED"), ("C1", "Device", "C")):
    at = SYMBOLS.index('(comp (ref "%s")' % ref)
    end = SYMBOLS.index("\n", at)
    SYMBOLS = SYMBOLS[:end - 1] + ' (libsource (lib "%s") (part "%s")))' % (lib, part) + SYMBOLS[end:]

PLUMB = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "target", "release", "plumb")


class Server:
    """One `plumb mcp` process, spoken to as a client does."""

    def __init__(self, jobs):
        env = dict(os.environ, PLUMB_JOBS=jobs)
        self.p = subprocess.Popen([PLUMB, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=env)
        self.n = 0
        self.hello = self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}})
        self.tell("notifications/initialized", {})

    def tell(self, method, params):
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method, "params": params}) + "\n")
        self.p.stdin.flush()

    def ask(self, method, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("the server went away")
            msg = json.loads(line)
            if msg.get("id") == self.n:
                return msg.get("result") if "result" in msg else {"protocol_error": msg.get("error")}

    def call(self, tool, **args):
        """(the report or what was said, the images, whether it is an error)"""
        t0 = time.time()
        r = self.ask("tools/call", {"name": tool, "arguments": args})
        if "protocol_error" in r:
            return {"protocol_error": r["protocol_error"]}, [], True, time.time() - t0
        texts = [c["text"] for c in r.get("content", []) if c.get("type") == "text"]
        images = [c for c in r.get("content", []) if c.get("type") == "image"]
        # a report comes as one block of text, JSON with its verdict first; anything else is words
        self.last_text = texts[0] if texts else ""
        try:
            body = json.loads(self.last_text)
        except ValueError:
            body = None
        if not isinstance(body, dict):
            body = {"said": "\n".join(texts)}
        return body, images, bool(r.get("isError")), time.time() - t0

    def stop(self):
        self.p.stdin.close()
        try:
            self.p.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.p.kill()


def main():
    root = os.path.join(tempfile.gettempdir(), "plumb-mcp-test")
    jobs = os.path.join(root, "jobs")
    for name in ("night", "second", "third"):
        d = os.path.join(root, name)
        os.makedirs(d, exist_ok=True)
        for f in os.listdir(d):         # each run from nothing: a board left by the last one is not this one's
            if os.path.isfile(os.path.join(d, f)):
                os.unlink(os.path.join(d, f))
    bad = 0

    def check(ok, what):
        nonlocal bad
        print(("ok    " if ok else "FAIL  ") + what)
        bad += 0 if ok else 1

    def until_done(s, job, limit=600):
        """Poll a job to its end: the last result, and how many times it said running."""
        said_running, t0 = 0, time.time()
        while True:
            body, images, err, _ = s.call("job_status", job=job, wait=20)
            if body.get("state") != "running" or time.time() - t0 > limit:
                return body, images, err, said_running
            said_running += 1

    s = Server(jobs)

    # 1. what there is
    names = [t["name"] for t in s.ask("tools/list", {}).get("tools", [])]
    want = ["guide", "lookup_part", "review_circuit", "check_placement", "place_board", "route_board", "job_status", "probe_copper", "fab_files"]
    check(names == want, "tools: the nine, in the order of work (%s)" % names)
    said = s.hello.get("instructions", "")
    check(all("`%s`" % n in said for n in want), "instructions: the order of work names every tool (%d characters; missing %s)" % (len(said), [n for n in want if "`%s`" % n not in said]))

    # 2. a circuit given as text: written into the folder, and reviewed
    d = os.path.join(root, "night")
    body, _, err, _ = s.call("review_circuit", netlist=NET, name="night", folder=d)
    net = os.path.join(d, "night.net")
    check(not err and os.path.exists(net) and open(net).read() == NET and "errors" in body, "text in: review_circuit takes the netlist as text and writes it (%s)" % list(body)[:6])
    body, _, err, _ = s.call("review_circuit", netlist=NET, name="bad name", folder=d)
    check(err and "letters, digits" in body.get("said", ""), "text in: a name that cannot name a file is refused (%s)" % body.get("said", "")[:80])
    body, _, err, _ = s.call("review_circuit")
    check(err and "netlist" in body.get("said", ""), "text in: with neither a path nor text, the call says what it needs (%s)" % body.get("said", "")[:90])

    # 3. the quick check: legal, in seconds, and no board made; too small is illegal
    body, images, err, took = s.call("check_placement", board=net, intent_text=intent())
    check(not err and body.get("verdict") == "legal" and not os.path.exists(os.path.join(d, "night.kicad_pcb")) and os.path.exists(os.path.join(d, "night.intent.toml")) and not images,
          "check: legal at 16 x 12, the intent taken as text, no board made (%s in %.1f s)" % (body.get("verdict"), took))
    check(s.last_text.startswith('{"verdict"'), "check: the reply itself starts with the verdict (%s)" % s.last_text[:40])
    body, _, err, took = s.call("check_placement", netlist=NET, name="second", folder=os.path.join(root, "second"), intent_text=intent(width=4, height=4))
    check(body.get("verdict") == "illegal", "check: 4 x 4 mm is illegal, and says why (%s: %s)" % (body.get("verdict"), str(body.get("summary"))[:80]))

    body, _, err, _ = s.call("place_board", netlist=NET, name="bare", folder=os.path.join(root, "second"))
    check(err and "no intent file" in body.get("said", ""), "text in: a circuit with no intent file is refused in words, not a traceback (%s)" % body.get("said", "")[:110])

    # 4. a placement outlasts the wait: a job; called again, the same job; another command waits its turn
    body, _, err, took = s.call("place_board", board=net, time=30, rounds=1, wait=0)
    job = body.get("job")
    check(not err and body.get("state") == "running" and job and took < 5, "job: place_board with wait 0 answers at once with a job (%s, %.1f s)" % (body.get("state"), took))
    again, _, _, _ = s.call("place_board", board=net, time=30, rounds=1, wait=0)
    check(again.get("job") == job, "job: the same call again is given the same job (%s / %s)" % (again.get("job"), job))
    busy, _, err, _ = s.call("fab_files", board=os.path.join(d, "night.kicad_pcb"), wait=0)
    check(err and "has a job running" in busy.get("said", "") and job in busy.get("said", ""), "job: another command on the board is told to wait, and for which job (%s)" % busy.get("said", "")[:100])

    # 5. its report, when it has ended: the verdict, the board, and the board's picture as an image
    body, images, err, polls = until_done(s, job)
    board = os.path.join(d, "night.kicad_pcb")
    png = [base64.b64decode(i.get("data", ""))[:8] == b"\x89PNG\r\n\x1a\n" and i.get("mimeType") == "image/png" for i in images]
    check(not err and body.get("verdict") == "complete" and os.path.exists(board), "job: job_status gives the placement's report when it has ended (%s after %d answers of running)" % (body.get("verdict"), polls))
    check(len(png) >= 1 and all(png), "pictures: the board's picture comes back as a PNG image with the report (%d images)" % len(png))
    after, images2, _, _ = s.call("job_status", job=job)
    check(after.get("verdict") == body.get("verdict") and len(images2) == len(images), "job: asked again after it has ended, the same report")
    none, _, err, _ = s.call("job_status", job="place-nothing-000000")
    check(err and "no job" in none.get("said", ""), "job: an id that is no job's is said (%s)" % none.get("said", "")[:60])

    # 6. a route that ends within the wait is its own result; pictures left out when not wanted
    body, images, err, took = s.call("route_board", board=board, options=["--tries", "1"], pictures=False, wait=300)
    check(not err and body.get("verdict") == "complete" and "job" not in body and not images, "direct: route_board within its wait returns the report itself, no pictures when not wanted (%s, %.1f s, %d images)" % (body.get("verdict"), took, len(images)))

    # 7. the server goes away mid-job: the job goes on, and a new server finds it by its id
    d3 = os.path.join(root, "third")
    body, _, _, _ = s.call("place_board", netlist=SYMBOLS, name="third", folder=d3, intent_text=intent(), time=30, rounds=1, wait=0)
    job3 = body.get("job")
    s.stop()
    s = Server(jobs)
    body, images, err, polls = until_done(s, job3)
    check(job3 and not err and body.get("verdict") == "complete" and os.path.exists(os.path.join(d3, "third.kicad_pcb")),
          "restart: a job started before the server went away is found by the next one, and its report given (%s)" % (body.get("verdict") or body))
    check(len(images) == 2 and os.path.exists(os.path.join(d3, "third-schematic.png")), "pictures: a board built from a circuit with its symbols named comes with its schematic's picture too (%d images)" % len(images))

    # 8. cancel
    body, _, _, _ = s.call("place_board", board=os.path.join(d3, "third.net"), time=120, wait=0)
    job4 = body.get("job")
    time.sleep(1.0)
    body, _, err, _ = s.call("job_status", job=job4, cancel=True, wait=20)
    check(job4 and err and "cancelled" in body.get("said", ""), "cancel: a running job is stopped and says so (%s)" % (body.get("said") or body))
    free, _, err, _ = s.call("check_placement", board=os.path.join(d3, "third.net"))
    check(not err and free.get("verdict") == "legal", "cancel: and the board is free for the next call (%s)" % (free.get("verdict") or free))

    # 9. the maker's files for the board placed in 5
    body, _, err, _ = s.call("fab_files", board=board, fab="jlcpcb", wait=300)
    check(not err and body.get("verdict") in ("ready", "ready with warnings"), "fab: the maker's files for the placed board (%s)" % (body.get("verdict") or body))
    s.stop()

    print("all passed" if not bad else "%d failed" % bad)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
