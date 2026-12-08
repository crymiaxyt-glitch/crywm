<p align="center"><picture><source media="(prefers-color-scheme: light)" srcset="assets/crywm-dark-128.png"><img src="assets/crywm-128.png" width="110" alt="crywm"></picture></p>

<h1 align="center">crywm</h1>

<p align="center">a tiling wayland compositor in rust with its own little desktop</p>

<p align="center">
<picture><source media="(prefers-color-scheme: light)" srcset="assets/tearminal-dark-64.png"><img src="assets/tearminal-64.png" width="44" alt="tearminal"></picture>
<picture><source media="(prefers-color-scheme: light)" srcset="assets/puddle-dark-64.png"><img src="assets/puddle-64.png" width="44" alt="puddle"></picture>
<picture><source media="(prefers-color-scheme: light)" srcset="assets/bleary-dark-64.png"><img src="assets/bleary-64.png" width="44" alt="bleary"></picture>
<picture><source media="(prefers-color-scheme: light)" srcset="assets/weep-dark-64.png"><img src="assets/weep-64.png" width="44" alt="weep"></picture>
<picture><source media="(prefers-color-scheme: light)" srcset="assets/sniffle-dark-64.png"><img src="assets/sniffle-64.png" width="44" alt="sniffle"></picture>
</p>

## what it is

crywm tiles your windows and looks good doing it
it comes with everything a desktop needs so you dont have to glue ten programs together
or turn the extras off and just use the window manager with your own stuff

- six layouts tile dwindle grid center monocle and float
- rounded corners gradient borders glow shadows and smooth animations
- 9 workspaces per monitor and multi monitor with a drag and drop monitor layout
- 22 colour themes and every app follows the theme live
- real wallpapers you can download and cycle with mod w
- screen sharing that works in browsers discord and obs
- night light idle lock screen off and fractional scaling
- touchpad swipe to switch workspaces
- updates straight from github with a notification
- a plugin store anyone can add to

## the apps

| app | what |
|---|---|
| cry-bar | the bar with workspaces clock wifi sound battery and a tray |
| cry-dock | the dock |
| cry-launcher | app search calculator and commands on mod d |
| cry-notify | notifications |
| cry-osd | volume and brightness popup |
| cry-power | lock sleep restart shut down on mod escape |
| cry-lock | the lock screen |
| cry-shot | screenshots colour picker and screen recording on print |
| cry-cursor | cursor themes |
| cry-quotes | a quote on each monitor in the opposite colour of your wallpaper |
| puddle | file manager |
| bleary | image viewer |
| tearminal | terminal |
| sob | shell |
| weep | browser |
| sniffle | plugin store |
| crywm-setup | settings and the first run wizard |

## install

you need rust plus libseat libinput mesa libudev and libxkbcommon

```
git clone https://github.com/crymiaxyt-glitch/crywm
cd crywm
cargo build --release
sudo extra/install.sh /usr/local
```

then pick crywm at login or run `crywm` from a tty
first time it opens a setup wizard where you pick your keys theme and how much of the desktop you want

| desktop | what you get |
|---|---|
| full | every cry app |
| hybrid | bar notifications launcher but your own terminal and apps |
| minimal | just the window manager |

## keys

mod is super unless you picked alt in setup

| key | does |
|---|---|
| mod enter | terminal |
| mod d | launcher |
| mod q | close window |
| mod 1 to 9 | go to workspace |
| mod shift 1 to 9 | move window to workspace |
| mod j k | focus next or previous |
| mod shift j k | swap windows |
| mod h l | make the main window smaller or bigger |
| mod space | make it the main window |
| mod shift space | float or tile |
| mod f | fullscreen |
| mod tab | next layout |
| mod w | next wallpaper |
| mod shift l | lock |
| mod escape | power menu |
| print | screenshot |

change any of them in settings under shortcuts

## settings

run `crywm-setup` or find settings in the launcher
everything applies right away no restart needed
the config lives in `~/.config/crywm/config` if you like editing files

## plugin store

themes wallpapers presets bar modules scripts and launcher add ons made by other people
open sniffle from the launcher
the ones that run code are marked and ask before installing so you can read them first

want to add yours read [store/CONTRIBUTING.md](store/CONTRIBUTING.md)

## updates

crywm checks github every few hours and tells you how many updates behind you are
hit update now on the notification or run

```
crywm --update
```

it pulls builds and installs in a terminal so you can watch
turn the check off in settings under about

## help

- `crywm --check` tells you whats wrong with your config
- logs are in `~/.local/state/crywm/crywm.log`
- `crywm --nested` runs it in a window inside your current desktop for trying stuff out
- `crywm --help` lists everything else

## license

mit
