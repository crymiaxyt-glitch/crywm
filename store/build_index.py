#!/usr/bin/env python3
"""Check every plugin in store/plugins and rebuild store/index.json.

Run it from anywhere:  python3 store/build_index.py
It exits with an error (and changes nothing) if a plugin breaks the rules.
"""
import json, os, re, sys
try:
    import tomllib
except ImportError:  # python < 3.11
    sys.exit("needs python 3.11 or newer")

HERE = os.path.dirname(os.path.abspath(__file__))
PLUGINS = os.path.join(HERE, "plugins")
KINDS = {"theme", "wallpapers", "preset"}
ID = re.compile(r"^[a-z0-9][a-z0-9-]{0,47}$")
FILE = re.compile(r"^[A-Za-z0-9_-][A-Za-z0-9_.-]{0,95}$")
EXTS = {"png", "jpg", "jpeg", "webp", "md"}
COLOR = re.compile(r"^#[0-9a-fA-F]{6}$")
MAX_FILE = 12 * 1024 * 1024

def fail(msg):
    sys.exit(f"store: {msg}")

entries = []
for pid in sorted(os.listdir(PLUGINS)):
    d = os.path.join(PLUGINS, pid)
    if not os.path.isdir(d):
        continue
    if not ID.match(pid):
        fail(f"{pid}: folder names are lowercase letters, digits and -")
    try:
        with open(os.path.join(d, "plugin.toml"), "rb") as f:
            m = tomllib.load(f)
    except FileNotFoundError:
        fail(f"{pid}: no plugin.toml")
    except tomllib.TOMLDecodeError as e:
        fail(f"{pid}: plugin.toml: {e}")
    if m.get("id") != pid:
        fail(f"{pid}: id in plugin.toml must be {pid!r}")
    for k in ("name", "kind"):
        if not isinstance(m.get(k), str) or not m[k].strip():
            fail(f"{pid}: needs {k}")
    for k in ("author", "description", "version"):
        if k in m and not isinstance(m[k], (str, int)) or isinstance(m.get(k), bool):
            fail(f"{pid}: {k} must be text")
    kind = m["kind"]
    if kind not in KINDS:
        fail(f"{pid}: kind must be one of {sorted(KINDS)}")
    files = []
    for f in sorted(os.listdir(d)):
        if f == "plugin.toml":
            continue
        p = os.path.join(d, f)
        ext = f.rsplit(".", 1)[-1].lower() if "." in f else ""
        if os.path.islink(p) or not os.path.isfile(p) or not FILE.match(f) or ext not in EXTS:
            fail(f"{pid}/{f}: only images (png jpg webp) and .md files, no folders")
        if os.path.getsize(p) > MAX_FILE:
            fail(f"{pid}/{f}: bigger than 12 MB")
        files.append(f)
    e = {
        "id": pid,
        "name": m["name"],
        "author": m.get("author", ""),
        "description": m.get("description", ""),
        "kind": kind,
        "version": str(m.get("version", "")),
        "files": files,
    }
    if kind == "theme":
        t = m.get("theme")
        keys = ("active", "inactive", "bg", "bg2", "accent2")
        if not isinstance(t, dict) or any(not COLOR.match(str(t.get(k, ""))) for k in keys):
            fail(f"{pid}: a theme needs [theme] with {', '.join(keys)} as #rrggbb")
        e["theme"] = {k: t[k] for k in keys}
    elif kind == "preset":
        if not isinstance(m.get("look"), dict) or not m["look"]:
            fail(f"{pid}: a preset needs a [look] table")
    elif kind == "wallpapers":
        if not any(not f.endswith(".md") for f in files):
            fail(f"{pid}: a wallpaper pack needs at least one image")
    entries.append(e)

out = os.path.join(HERE, "index.json")
with open(out, "w") as f:
    json.dump({"plugins": entries}, f, indent=1, ensure_ascii=False)
    f.write("\n")
print(f"store: {len(entries)} plugins -> {os.path.relpath(out)}")
