#!/bin/sh
# Build and install crywm + every cry-* app.
#   extra/install.sh            → ~/.local   (no root needed; make sure ~/.local/bin is in PATH)
#   sudo extra/install.sh /usr/local
set -e
cd "$(dirname "$0")/.."
PREFIX=${1:-$HOME/.local}
if [ ! -x target/release/crywm ] || [ -n "$REBUILD" ]; then
    cargo build --release
fi
BINS="crywm crywm-setup cry-bar cry-dock cry-notify cry-osd cry-launcher cry-power cry-hint cry-cursor cry-lock cry-shot cry-quotes tearminal sob puddle bleary sniffle"
[ -x target/release/weep ] && BINS="$BINS weep"
install -d "$PREFIX/bin"
for b in $BINS; do
    install -m755 "target/release/$b" "$PREFIX/bin/$b"
done
install -Dm644 assets/crywm.svg "$PREFIX/share/icons/hicolor/scalable/apps/crywm.svg"
install -Dm644 assets/tearminal.svg "$PREFIX/share/icons/hicolor/scalable/apps/tearminal.svg"
for a in puddle bleary sniffle; do install -Dm644 assets/$a.svg "$PREFIX/share/icons/hicolor/scalable/apps/$a.svg"; done
install -Dm644 extra/crywm-setup.desktop "$PREFIX/share/applications/crywm-setup.desktop"
install -Dm644 extra/sniffle.desktop "$PREFIX/share/applications/sniffle.desktop"
install -Dm644 extra/puddle.desktop "$PREFIX/share/applications/puddle.desktop"
install -Dm644 extra/bleary.desktop "$PREFIX/share/applications/bleary.desktop"

# weep: Chromium's runtime goes to <prefix>/lib/weep (the binary looks there)
CEF=$(ls -d third_party/cef/*/cef_linux_x86_64 2>/dev/null | tail -1)
if [ -x target/release/weep ] && [ -n "$CEF" ]; then
    L="$PREFIX/lib/weep"
    install -d "$L/locales"
    # libcef.so ships with ~1.3 GB of debug info: strip it on the way
    strip --strip-unneeded -o "$L/libcef.so" "$CEF/libcef.so" 2>/dev/null || install -m644 "$CEF/libcef.so" "$L/libcef.so"
    chmod 644 "$L/libcef.so"
    for f in libvk_swiftshader.so libvulkan.so.1 vk_swiftshader_icd.json icudtl.dat v8_context_snapshot.bin resources.pak chrome_100_percent.pak chrome_200_percent.pak; do
        install -m644 "$CEF/$f" "$L/$f"
    done
    # Chromium only uses its locale for a few built-in strings: English plus your
    # language is enough (~50 MB less). WEEP_LOCALES=all installs every one.
    if [ "${WEEP_LOCALES:-}" = all ]; then
        install -m644 "$CEF"/locales/*.pak "$L/locales/"
    else
        install -m644 "$CEF/locales/en-US.pak" "$L/locales/"
        lang=${LANG%%.*}
        for want in "$(echo "$lang" | tr _ -)" "${lang%%_*}" $WEEP_LOCALES; do
            [ -f "$CEF/locales/$want.pak" ] && install -m644 "$CEF/locales/$want.pak" "$L/locales/"
        done
    fi
    install -Dm644 assets/weep.svg "$PREFIX/share/icons/hicolor/scalable/apps/weep.svg"
    install -Dm644 extra/weep.desktop "$PREFIX/share/applications/weep.desktop"
    echo "weep: Chromium runtime in $L ($(du -sh "$L" | cut -f1))"
fi
echo "installed to $PREFIX/bin: $BINS"
echo
echo "cry-lock checks passwords with PAM service: $( [ -e /etc/pam.d/cry-lock ] && echo cry-lock || ([ -e /etc/pam.d/swaylock ] && echo swaylock || echo login) )"
echo "  to give it its own:  echo 'auth include login' | sudo tee /etc/pam.d/cry-lock"
echo
echo "for display managers (needs root):"
echo "  sudo install -Dm644 extra/crywm.desktop /usr/share/wayland-sessions/crywm.desktop"
