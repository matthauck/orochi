#!/usr/bin/env python3
"""A fake `codex app-server` for tests: replays a recorded transcript.

env FAKE_CODEX_FIXTURE  JSONL of {"dir": "in"|"out", "msg": {...}} (in = server -> client)
env FAKE_CODEX_LOG      every line the client sends is appended here
env FAKE_CODEX_ROOT     replaces `@ROOT@` in the fixture (a test's temp dir)
Each client request is matched to the next recorded request; the recorded server messages that
followed it are replayed (ids of responses rewritten to the client's), pausing at a server
request until the client answers it. Requests with no recorded counterpart get an empty reply.
"""
import json, os, sys

root = os.environ.get("FAKE_CODEX_ROOT", "")
fixture = [json.loads(l.replace("@ROOT@", root)) for l in open(os.environ["FAKE_CODEX_FIXTURE"])]
log = open(os.environ["FAKE_CODEX_LOG"], "a", buffering=1)
pos = 0


def send(m):
    sys.stdout.write(json.dumps(m) + "\n")
    sys.stdout.flush()


def read():
    line = sys.stdin.readline()
    if not line:
        return None
    log.write(line if line.endswith("\n") else line + "\n")
    return json.loads(line)


def next_out():
    global pos
    while pos < len(fixture):
        e = fixture[pos]
        pos += 1
        if e["dir"] == "out":
            return e["msg"]
    return None


def replay_in(client_id, recorded_id):
    """Replay `in` entries up to the next `out`; the response to `recorded_id` gets the client's id."""
    global pos
    while pos < len(fixture) and fixture[pos]["dir"] == "in":
        m = dict(fixture[pos]["msg"])
        pos += 1
        if "method" not in m and m.get("id") == recorded_id:
            m["id"] = client_id
        send(m)
        if "method" in m and "id" in m:  # a server request: wait for the answer
            read()
            # Skip the recorded answer to it, then carry on replaying.
            if pos < len(fixture) and fixture[pos]["dir"] == "out" and "method" not in fixture[pos]["msg"]:
                pos += 1


while True:
    req = read()
    if req is None:
        break
    if "method" not in req:
        continue
    if "id" not in req:  # notification (initialized)
        if pos < len(fixture) and fixture[pos]["dir"] == "out" and fixture[pos]["msg"].get("method") == req["method"]:
            pos += 1
            replay_in(None, None)
        continue
    save = pos
    rec = None
    # Look ahead for the recorded request with this method.
    while pos < len(fixture):
        e = fixture[pos]
        pos += 1
        if e["dir"] == "out" and e["msg"].get("method") == req["method"]:
            rec = e["msg"]
            break
    if rec is None:
        pos = save
        send({"id": req["id"], "result": {"data": []}})
        continue
    replay_in(req["id"], rec["id"])
