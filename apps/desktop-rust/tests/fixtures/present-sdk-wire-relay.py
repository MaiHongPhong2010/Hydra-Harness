"""Forward real SDK stdio unchanged and retain ordered JSON-RPC frames."""

import json
from pathlib import Path
import subprocess
import sys
from threading import Lock, Thread


trace = Path(sys.argv[1]).open("w", encoding="utf-8")
lock = Lock()
process = subprocess.Popen(sys.argv[2:], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                           stderr=sys.stderr.buffer)


def forward(source, destination, direction):
    for line in iter(source.readline, b""):
        frame = json.loads(line)
        with lock:
            trace.write(json.dumps({"direction": direction, "frame": frame}) + "\n")
            trace.flush()
        destination.write(line)
        destination.flush()


Thread(target=forward, args=(sys.stdin.buffer, process.stdin, "request"), daemon=True).start()
forward(process.stdout, sys.stdout.buffer, "response")
code = process.wait(timeout=15)
trace.close()
raise SystemExit(code)
