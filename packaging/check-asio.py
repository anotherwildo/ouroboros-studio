"""Uses Steinberg's sample ASIO driver in a running studio (for the test builds).

    check-asio.py PORT
"""
import json
import sys
import time
import urllib.request

http = f"http://127.0.0.1:{sys.argv[1]}"


def state():
    return json.load(urllib.request.urlopen(http + "/api/state", timeout=30))


def do(**a):
    r = urllib.request.Request(http + "/api/action", json.dumps(a).encode(), {"content-type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=30))


def wait(what, until, secs=40):
    end = time.time() + secs
    while time.time() < end:
        s = state()
        if until(s["audio"]):
            print(what + ":", json.dumps({k: s["audio"][k] for k in ("asio", "using_input", "using_output", "problem")}), s["sr"], "Hz")
            return s
        time.sleep(0.5)
    sys.exit(f"{what}: it never happened. {json.dumps(state()['audio'])}")


NAME = "ASIO Sample"
do(type="audio_refresh")
wait("found the driver", lambda a: NAME in a["asio_drivers"])
do(type="audio_device", asio=NAME)
s = wait("using it", lambda a: a["asio"] and a["using_output"] == NAME)
assert s["io"]["inputs"] >= 8 and s["sr"] == 44100, s["io"]
if len(sys.argv) > 2:
    sys.exit()  # leave it on
do(type="asio_settings")  # this one has none; nothing should happen
do(type="audio_device", asio="Not A Driver")
wait("a driver that isn't there", lambda a: "Not A Driver" in a["problem"] and not a["asio"])
do(type="audio_device", asio="")
wait("back to Windows audio", lambda a: not a["asio"] and a["choice"]["asio"] == "" and "Not A Driver" not in a["problem"])
