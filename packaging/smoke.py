"""Start the installed desktop app with demo downloads and check that it stays up.

Usage: smoke.py <rustle-desktop program> <testserver program>
Leaves the app and the test server running, so the caller can take a screenshot.
"""

import atexit
import os
import platform
import sqlite3
import subprocess
import sys
import time
import urllib.request

app, testserver = (os.path.abspath(a) for a in sys.argv[1:3])
home = os.path.expanduser("~")
DATA = {
    "Windows": os.path.join(os.environ.get("LOCALAPPDATA", ""), "rustle"),
    "Darwin": os.path.join(home, "Library", "Application Support", "rustle"),
    "Linux": os.environ.get("XDG_DATA_HOME", os.path.join(home, ".local", "share")) + "/rustle",
}[platform.system()]
# file name, size, port, bytes per second for each connection
DEMO = [
    ("photos-2026.zip", 84_300_000, 9101, 0),
    ("conference-talk.mp4", 648_000_000, 9102, 2_000_000),
    ("fedora-workstation-44.iso", 2_147_000_000, 9103, 1_700_000),
    ("ubuntu-26.04-desktop-amd64.iso", 1_980_000_000, 9104, 3_600_000),
]


log = open("smoke.log", "w+")
atexit.register(lambda: print(open("smoke.log").read(), flush=True))


def start():
    # Not this script's own output, or the pipeline waits for the app to end.
    process = subprocess.Popen([app], stdout=log, stderr=log)
    for _ in range(60):
        time.sleep(0.5)
        if process.poll() is not None:
            sys.exit(f"the app stopped with exit code {process.returncode}")
        try:
            with urllib.request.urlopen("http://127.0.0.1:8760/api/health", timeout=1) as r:
                assert r.read() == b"ok"
                return process
        except OSError:
            pass
    sys.exit("the app did not answer on port 8760 within 30 seconds")


# The first start creates the state database.
first = start()
first.kill()
first.wait()

downloads = os.path.join(home, "Downloads")
os.makedirs(downloads, exist_ok=True)
db = sqlite3.connect(os.path.join(DATA, "desktop.db"))
for name, size, port, rate in DEMO:
    subprocess.Popen([testserver, str(size), str(port), str(rate)], stdout=log, stderr=log)
    db.execute(
        "INSERT INTO jobs (url, file_name, dest, connections, status, created_at)"
        " VALUES (?, ?, ?, 8, 'running', ?)",
        (f"http://127.0.0.1:{port}/{name}", name, os.path.join(downloads, name), int(time.time())),
    )
db.commit()
db.close()

second = start()
time.sleep(10)
if second.poll() is not None:
    sys.exit(f"the app stopped with exit code {second.returncode}")
finished = os.path.join(downloads, DEMO[0][0])
assert os.path.getsize(finished) == DEMO[0][1], f"{finished} is not complete"
print("ok: the app runs and finished a download")
