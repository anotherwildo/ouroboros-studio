"""Gets each suite app's own installer, for the suite's.

    fetch.py windows|Apple-Silicon|Intel releases|builds FOLDER

releases: the newest release of each app that has an installer for this system. What a real
          suite is made of.
builds:   the newest build of each app from its repository's own branches, for trying the
          suite out.

Uses GitHub's gh, which needs GH_TOKEN.  Writes FOLDER/<key>.<ext> and FOLDER/versions.json.
"""
import fnmatch
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import zipfile

OWNER = "anotherwildo"
here = pathlib.Path(__file__).resolve().parent


def api(path: str):
    return json.loads(subprocess.run(["gh", "api", path], check=True, capture_output=True, text=True,
                                     encoding="utf-8").stdout)


def from_release(repo: str, pattern: str, into: str) -> str:
    for rel in api(f"repos/{OWNER}/{repo}/releases?per_page=50"):
        if rel["draft"] or rel["prerelease"]:
            continue
        for a in rel["assets"]:
            if fnmatch.fnmatchcase(a["name"], pattern):
                subprocess.run(["gh", "release", "download", rel["tag_name"], "-R", f"{OWNER}/{repo}",
                                "-p", a["name"], "-D", into], check=True)
                return f"release {rel['tag_name']}"
    sys.exit(f"{repo} has no release with {pattern} yet")


def from_build(repo: str, artifact: str, pattern: str, into: str) -> str:
    found = [a for a in api(f"repos/{OWNER}/{repo}/actions/artifacts?per_page=100&name={artifact}")["artifacts"]
             # never one built from somebody else's fork
             if not a["expired"] and a["workflow_run"]["head_repository_id"] == a["workflow_run"]["repository_id"]]
    if not found:
        sys.exit(f"{repo} has no build called {artifact}")
    a = max(found, key=lambda a: a["created_at"])
    z = pathlib.Path(into, "artifact.zip")
    with open(z, "wb") as fh:
        subprocess.run(["gh", "api", f"repos/{OWNER}/{repo}/actions/artifacts/{a['id']}/zip"], check=True, stdout=fh)
    with zipfile.ZipFile(z) as f:
        for n in f.namelist():
            if fnmatch.fnmatchcase(os.path.basename(n), pattern):
                pathlib.Path(into, os.path.basename(n)).write_bytes(f.read(n))
    z.unlink()
    return f"build of {a['workflow_run']['head_branch']} from {a['created_at']}"


def main():
    system, source, folder = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
    folder.mkdir(parents=True, exist_ok=True)
    versions = {}
    for app in json.loads((here / "apps.json").read_text(encoding="utf-8")):
        artifact, pattern = (x.replace("@ARCH@", system) for x in app["windows" if system == "windows" else "mac"])
        with tempfile.TemporaryDirectory() as tmp:
            where = from_release(app["repo"], pattern, tmp) if source == "releases" \
                else from_build(app["repo"], artifact, pattern, tmp)
            files = [p for p in pathlib.Path(tmp).iterdir() if fnmatch.fnmatchcase(p.name, pattern)]
            if len(files) != 1:
                sys.exit(f"{app['name']}: expected one {pattern}, got {[p.name for p in files]}")
            out = folder / (app["key"] + files[0].suffix)
            out.write_bytes(files[0].read_bytes())
            versions[app["key"]] = re.search(r"-(\d+(?:\.\d+)+)-", files[0].name).group(1)
            print(f"{app['name']} {versions[app['key']]}: {files[0].name}, {out.stat().st_size >> 20} MB, {where}", flush=True)
    (folder / "versions.json").write_text(json.dumps(versions, indent=1))


main()
