#!/bin/sh
# Publish a crywm release on GitHub with ready-built files, so everyone's
# "Update now" is a quick download.
#
#   extra/release.sh 0.3.0
#
# It bumps the version, builds, commits, tags, pushes, then uploads:
#   crywm-<version>-<arch>-linux.tar.gz   everything install.sh installs (bin/ share/)
#   weep-runtime-linux.tar.gz             weep's Chromium engine (lib/weep), if built
#   and a .sha256 for each. Release notes = commit messages since the last release.
# Needs a GitHub token with "repo": GITHUB_TOKEN=... or the one git saved for you.
set -e
cd "$(dirname "$0")/.."
V=${1:-}
case "$V" in
    [0-9]*.[0-9]*.[0-9]*) ;;
    *) echo "usage: extra/release.sh 0.3.0   (now: $(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1))"; exit 1 ;;
esac
repo=$(git remote get-url origin | sed -E 's#^(https://github.com/|git@github.com:|ssh://git@github.com/)##; s#\.git$##; s#/$##')
token=${GITHUB_TOKEN:-$(sed -n 's#^https://[^:]*:\([^@]*\)@github\.com.*#\1#p' "$HOME/.git-credentials" 2>/dev/null | head -1)}
[ -n "$token" ] || { echo "no github token: run with GITHUB_TOKEN=... or save one for git first"; exit 1; }
[ -z "$(git status --porcelain --untracked-files=no)" ] || { echo "commit your changes first"; exit 1; }
git rev-parse -q --verify "refs/tags/v$V" >/dev/null && { echo "v$V already exists"; exit 1; }
api() { curl -fsS -H "Authorization: Bearer $token" -H "Accept: application/vnd.github+json" "$@"; }

prev=$(git describe --tags --abbrev=0 2>/dev/null || true)
notes=$(git log --no-merges --format='- %s' ${prev:+$prev..}HEAD | grep -v '^- crywm [0-9]' || true)

echo "== crywm $V for $repo"
sed -i "0,/^version = \".*\"/s//version = \"$V\"/" Cargo.toml
cargo build --release
git commit -qam "crywm $V"
git tag -a "v$V" -m "crywm $V"

arch=$(uname -m)
dist=dist/$V
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
rm -rf "$dist"; mkdir -p "$dist"
sh extra/install.sh "$stage" >/dev/null
main=crywm-$V-$arch-linux.tar.gz
tar -C "$stage" --owner=0 --group=0 --exclude=./lib/weep -czf "$dist/$main" .
files=$main
if [ -d "$stage/lib/weep" ]; then
    tar -C "$stage" --owner=0 --group=0 -czf "$dist/weep-runtime-linux.tar.gz" ./lib/weep
    files="$files weep-runtime-linux.tar.gz"
fi
(cd "$dist" && for f in $files; do sha256sum "$f" > "$f.sha256"; done)
ls -lh "$dist"

git push -q origin HEAD "v$V"
body=$(python3 -I -c 'import json,sys; print(json.dumps({"tag_name": sys.argv[1], "name": "crywm " + sys.argv[2], "body": sys.argv[3] or "fixes and polish"}))' "v$V" "$V" "$notes")
rel=$(api -X POST "https://api.github.com/repos/$repo/releases" -d "$body")
id=$(printf '%s' "$rel" | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["id"])')
for f in $files; do
    for g in "$f" "$f.sha256"; do
        echo "uploading $g"
        api -X POST -H "Content-Type: application/octet-stream" --data-binary "@$dist/$g" \
            "https://uploads.github.com/repos/$repo/releases/$id/assets?name=$g" >/dev/null
    done
done
echo "== done: https://github.com/$repo/releases/tag/v$V"
