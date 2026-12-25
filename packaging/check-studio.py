"""Uses a running studio the way the page does (for the test builds).

    check-studio.py PORT

Turns pedals on, records a loop, changes the audio input or the ASIO block size
(which restarts the audio) and sees that everything is still there.
"""
import asyncio
import json
import sys
import time
import urllib.request

import websockets

port = sys.argv[1]
http = f"http://127.0.0.1:{port}"


def get(path):
    return urllib.request.urlopen(http + path, timeout=30).read()


for _ in range(120):
    try:
        hello = get("/api/hello")
        break
    except OSError:
        time.sleep(0.5)
else:
    sys.exit("the studio didn't start")
assert hello == b"ouroboros-studio", hello
assert b"Ouroboros Studio" in get("/")


def do(**a):
    r = urllib.request.Request(http + "/api/action", json.dumps(a).encode(), {"content-type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=30))


async def live(until, secs=20):
    """The live readings, once `until` is true of them."""
    end = time.time() + secs
    async with websockets.connect(f"ws://127.0.0.1:{port}/ws", max_size=None) as ws:
        while time.time() < end:
            m = json.loads(await ws.recv())
            if "live" in m and until(m):
                return m
    sys.exit("waited too long for the studio")


def state():
    return json.loads(get("/api/state"))


s = state()
print(len(s["catalog"]), "pedals,", len(s["rooms"]), "rooms,", s["sr"], "Hz;", json.dumps(s["audio"]))
assert s["audio"] and s["midi"]["backend"] == "native"
drums = next(r for r in s["rooms"] if r["kind"] == "drums")
kit = next(p for p in drums["slots"] if p["kind"] == "drums")
play = next(i for i, x in enumerate(kit["specs"]) if x["key"] == "play")
do(type="set", room=drums["id"], id=kit["id"], index=play, value=1.0)
m = asyncio.run(live(lambda m: m["live"]["master"][0] > 0.01))
print("the drums play: level", round(m["live"]["master"][0], 3))

rid = str(drums["id"])
first = lambda m: m["loops"][rid]["tracks"][0]
press = lambda: do(type="loop", room=drums["id"], track=0, **{"do": "rec_play"})
going = lambda m: first(m)["state"] in ("recording", "playing", "overdubbing") and not first(m)["waiting"]
press()
asyncio.run(live(going))  # it starts on the measure
time.sleep(3)
press()
m = asyncio.run(live(lambda m: going(m) and first(m)["has_loop"] and first(m)["peak"] > 0.01))
print("the loop plays:", json.dumps(first(m)))

# with ASIO, its block size; otherwise the input
asio = s["audio"]["asio"]
change = {"block": asio["block"]} if asio else {"input": "(none)"}
do(type="audio_device", **change)
for _ in range(60):
    time.sleep(0.5)
    s = state()
    a = s["audio"]
    if all(a["choice"][k] == v for k, v in change.items()) and (a["asio"] or a["using_input"] == ""):
        break
else:
    sys.exit("the audio didn't change")
time.sleep(1)
m = asyncio.run(live(lambda m: first(m)["has_loop"] and not first(m)["waiting"]))
assert len(state()["rooms"]) == 5
print("after changing the audio, the loop is still there:", json.dumps(first(m)))
assert bool(state()["audio"]["asio"]) == bool(asio)
do(type="audio_device", **({"block": 0} if asio else {"input": ""}))
