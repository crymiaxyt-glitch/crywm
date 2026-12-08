#!/usr/bin/env python3
"""Check every plugin in store/plugins and rebuild store/index.json.

Run it from anywhere:  python3 store/build_index.py
The folder name is the plugin's id. A folder called "My Cool Theme" is
renamed to "my-cool-theme" for you. It exits with an error (and writes
nothing) if a plugin breaks the rules.
"""
import json, os, re, sys
try:
    import tomllib
except ImportError:  # python < 3.11
    sys.exit("needs python 3.11 or newer")

HERE = os.path.dirname(os.path.abspath(__file__))
PLUGINS = os.path.join(HERE, "plugins")
KINDS = {"theme", "wallpapers", "preset", "bar-module", "script", "launcher"}
CODE = {"bar-module", "script", "launcher"}
ID = re.compile(r"^[a-z0-9][a-z0-9-]{0,47}$")
FILE = re.compile(r"^[A-Za-z0-9_-][A-Za-z0-9_.-]{0,95}$")
EXTS = {"png", "jpg", "jpeg", "webp", "svg", "md", "txt"}
CODE_EXTS = {"sh", "py", "js", "rb", "pl", "lua", "json"}
COLOR = re.compile(r"^#[0-9a-fA-F]{6}$")
# plugins by these authors show as "featured" in sniffle (people can't set it themselves)
TEAM = {"crymiaxyt-glitch"}
MAX_FILE = 12 * 1024 * 1024

def fail(msg):
    sys.exit(f"store: {msg}")

def slug(name):
    s = re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")
    return s[:48].strip("-")

# folder names become ids: fix them up first
for name in sorted(os.listdir(PLUGINS)):
    d = os.path.join(PLUGINS, name)
    if not os.path.isdir(d) or ID.match(name):
        continue
    new = slug(name)
    if not new:
        fail(f"{name!r}: give the folder a name with some letters in it")
    if os.path.exists(os.path.join(PLUGINS, new)):
        fail(f"{name!r} would become {new!r}, but that plugin already exists. pick another name")
    os.rename(d, os.path.join(PLUGINS, new))
    print(f"store: renamed {name!r} -> {new!r} (the folder name is the plugin id)")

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
    if "id" in m and m["id"] != pid:
        fail(f"{pid}: id in plugin.toml says {m['id']!r} but the folder is {pid!r}. just delete the id line")
    for k in ("name", "kind"):
        if not isinstance(m.get(k), str) or not m[k].strip():
            fail(f"{pid}: needs {k}")
    for k in ("author", "description", "version"):
        if k in m and not isinstance(m[k], (str, int)) or isinstance(m.get(k), bool):
            fail(f"{pid}: {k} must be text")
    kind = m["kind"]
    if kind not in KINDS:
        fail(f"{pid}: kind must be one of {sorted(KINDS)}")
    exts = EXTS | CODE_EXTS if kind in CODE else EXTS
    files = []
    for f in sorted(os.listdir(d)):
        if f == "plugin.toml":
            continue
        p = os.path.join(d, f)
        ext = f.rsplit(".", 1)[-1].lower() if "." in f else ""
        if os.path.islink(p) or not os.path.isfile(p) or not FILE.match(f) or ext not in exts:
            kinds = "images, .md, .txt and scripts" if kind in CODE else "images (png jpg webp svg), .md and .txt"
            fail(f"{pid}/{f}: a {kind} plugin can only have {kinds}, no folders")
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
        "featured": str(m.get("author", "")) in TEAM,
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
        if not any(f.rsplit(".", 1)[-1].lower() in {"png", "jpg", "jpeg", "webp"} for f in files):
            fail(f"{pid}: a wallpaper pack needs at least one image")
    if kind in CODE:
        r = m.get("run")
        if not isinstance(r, dict) or r.get("exec") not in files:
            fail(f"{pid}: needs [run] with exec = the name of its script (one of {files})")
        run = {"exec": r["exec"], "interval": int(r.get("interval", 0)), "click": str(r.get("click", "")), "keyword": str(r.get("keyword", ""))}
        if kind == "bar-module" and run["interval"] < 1:
            fail(f"{pid}: a bar module needs interval = seconds between runs")
        if kind == "launcher" and not re.match(r"^[A-Za-z0-9]{1,16}$", run["keyword"]):
            fail(f"{pid}: a launcher plugin needs keyword = a short word like \"em\"")
        e["run"] = run
    elif "run" in m:
        fail(f"{pid}: only bar-module, script and launcher plugins can have [run]")
    entries.append(e)

out = os.path.join(HERE, "index.json")
with open(out, "w") as f:
    json.dump({"plugins": entries}, f, indent=1, ensure_ascii=False)
    f.write("\n")
print(f"store: {len(entries)} plugins -> {os.path.relpath(out)}")
