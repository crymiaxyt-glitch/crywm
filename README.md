<p align="center"><img src="assets/crywm-128.png" width="96" alt="crywm"></p>

# crywm

a tiling wayland compositor in rust with its own little desktop

bar dock launcher notifications file manager image viewer screenshots browser terminal and shell all made for it

## apps

- cry-bar the bar
- cry-dock the dock
- cry-launcher app search on mod d
- cry-notify notifications
- cry-shot screenshots and recording on print
- puddle file manager
- bleary image viewer
- tearminal terminal
- sob shell
- weep browser
- crywm-setup settings

## install

```
cargo build --release
sudo extra/install.sh /usr/local
```

then pick crywm at login or just run `crywm` from a tty

## settings

run `crywm-setup` or open settings from the launcher

## plugin store

themes wallpapers and presets from anyone in settings under plugin store
want to add yours read [store/CONTRIBUTING.md](store/CONTRIBUTING.md)

## updates

crywm tells you when github has a newer version just hit update now or run `crywm --update`
