#!/usr/bin/env python3
# crywm script plugin: talks to crywm over its IPC socket ($CRYWM_SOCK),
# one JSON object per line. crywm starts it at login and restarts it if it dies.
import json, os, socket

MANY = 5
sock = socket.socket(socket.AF_UNIX)
sock.connect(os.environ["CRYWM_SOCK"])
f = sock.makefile("rw")

def send(obj):
    f.write(json.dumps(obj) + "\n")
    f.flush()

send({"cmd": "subscribe"})
ours = set()  # workspaces we switched to grid: (output, n)
for line in f:
    ev = json.loads(line)
    if ev.get("event") != "state":
        continue
    for ws in ev.get("workspaces", []):
        if not ws.get("focused"):
            continue
        key = (ws["output"], ws["n"])
        if ws["windows"] >= MANY and ws["layout"] == "tile":
            ours.add(key)
            send({"cmd": "action", "action": "layout grid"})
        elif ws["windows"] < MANY and ws["layout"] == "grid" and key in ours:
            ours.discard(key)
            send({"cmd": "action", "action": "layout tile"})
