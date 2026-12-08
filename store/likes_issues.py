#!/usr/bin/env python3
"""Make sure every store plugin has a "likes: <id>" issue (label: likes).
A 👍 on that issue is a like in sniffle. Run by .github/workflows/store-likes.yml
with the workflow's own GITHUB_TOKEN, so nobody's personal token is needed."""
import json, os, sys, urllib.request

repo = os.environ.get("GITHUB_REPOSITORY", "crymiaxyt-glitch/crywm")
token = os.environ.get("GITHUB_TOKEN") or sys.exit("needs GITHUB_TOKEN")
here = os.path.dirname(os.path.abspath(__file__))

def call(method, path, body=None):
    req = urllib.request.Request(f"https://api.github.com/repos/{repo}{path}", method=method,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json", "User-Agent": "crywm-store"})
    with urllib.request.urlopen(req) as r:
        return json.load(r)

have, page = set(), 1
while True:
    issues = call("GET", f"/issues?labels=likes&state=all&per_page=100&page={page}")
    have |= {i["title"][len("likes: "):].strip() for i in issues if i["title"].startswith("likes: ")}
    if len(issues) < 100:
        break
    page += 1

plugins = json.load(open(os.path.join(here, "index.json")))["plugins"]
for p in plugins:
    if p["id"] in have:
        continue
    call("POST", "/issues", {
        "title": f"likes: {p['id']}",
        "labels": ["likes"],
        "body": f"👍 this issue to like **{p['name']}** ({p['kind']}) in the crywm plugin store.\n\n"
                f"{p.get('description', '')}\n\nthe code: https://github.com/{repo}/tree/main/store/plugins/{p['id']}",
    })
    print(f"made likes: {p['id']}")
print(f"{len(plugins)} plugins, {len(have)} already had a likes page")
