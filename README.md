<p align="center"><img src="assets/crywm-128.png" width="96" alt="crywm"></p>

# crywm

A fast, good-looking tiling Wayland compositor written in Rust on top of [smithay](https://github.com/Smithay/smithay).

- Six layouts: tile (master/stack), dwindle (spiral), grid, center-master, monocle and float, with 9 workspaces per monitor and multi-monitor support
- Rounded corners (the window contents are clipped too), gradient focus borders that can spin, accent glow, soft drop shadows, and dim or transparent unfocused windows, all drawn with small GLES shaders
- **Real wallpapers** downloaded from [dharmx/walls](https://github.com/dharmx/walls), decoded off the main thread, cycled with `mod+w` and optionally rotated on a timer. The fallback is a dithered gradient.
- A built-in screenshot (`Print` saves to `~/Pictures`) that works on the TTY too
- Pop, fade or slide window-open animations, slide or fade workspace switches, and smooth, spring or linear curves
- Damage-tracked rendering: idle windows cost nothing, and fullscreen windows can go straight to scanout
- layer-shell support for waybar, mako, fuzzel, rofi, swaybg and similar tools, plus dmabuf for GPU apps, clipboard, primary selection and wlr-data-control
- **Settings** (`crywm-setup`, or `crywm --settings`): a home screen with search and categories (System, Personalization, Desktop,
  Windows, Keyboard & mouse, Shortcuts, Apps), each with tabs across the top. Every change applies live. First run opens the 10-step
  wizard instead (`crywm --setup` / `crywm-setup --wizard`).
- **Monitor layout** in Settings → System → Display: drag monitors into place, then pick resolution, refresh rate, main monitor or turn one off.
  After Apply you get 15 seconds to confirm before it reverts.
- Window rules (float, fullscreen, workspace, opacity and size by app id or title), live config reload, and a headless backend for testing
- The **cry desktop**: its own bar, dock, notifications, launcher, OSD and power menu, plus a cursor manager with 12 themes from GitHub (see below)
- **22 colour themes** (Crimson, Mocha, Tokyo, Rosé, Gruvbox, Nord, Dracula, Everforest, Kanagawa, Catppuccin Macchiato, One Dark, Solarized, Ayu, Oxocarbon, Sakura, Matrix, Sunset, Ocean, Synthwave, Material, Amber, Mono); panels and menus take on the theme too
- An IPC socket (`$CRYWM_SOCK`, JSON lines) and the cursor-shape protocol, so app cursors follow your theme

## The cry apps

Each one is a separate program with its own config file in `~/.config/crywm/`. All of them follow your crywm theme live.
crywm starts the daemons, restarts them if they crash, and stops one the moment you switch it off
(`crywm-setup` → Desktop → Components, or `[components]` in the config).

| app | what it does | config |
|---|---|---|
| `cry-bar` | workspaces (dots / numbers / roman), layout, window title, clock with a calendar, CPU, RAM, temperature, Wi-Fi (click it: scan, connect with a password, disconnect, forget; needs NetworkManager), volume (scroll / click), brightness, battery, do-not-disturb bell, power button | `bar.toml` |
| `cry-dock` | pinned and running apps, magnification on hover, auto-hide, launch bounce. Click to focus (again cycles windows), middle-click for a new window, right-click to pin or unpin | `dock.toml` |
| `cry-notify` | notification daemon: actions, replace, urgency, icons and images, hover to pause, do not disturb. `cry-notify send "title" "body"` works like notify-send | `notify.toml` |
| `cry-launcher` | `mod+d`: fuzzy app search that learns what you use, `=2^10` calculator, `>cmd` runs a command and `>>cmd` runs it in a terminal | `launcher.toml` |
| `cry-osd` | volume and brightness pop-up; the media keys are bound by default (`cry-osd volume +5`) | `osd.toml` |
| `cry-power` | `mod+Escape`: lock, sleep, log out, restart, shut down (with confirmation) | `power.toml` |
| `cry-hint` | the banner at the top that offers **Configure** / **Skip** for apps you haven't set up yet | none |
| `weep` | the web browser: see [weep](#weep-web-browser) | `~/.local/share/weep` |
| `cry-cursor` | `cry-cursor install all`, `cry-cursor set Bibata-Modern-Ice 32`, or no arguments for the picker | `input.cursor_theme` |
| `cry-shot` | **Print** opens it over a frozen screen: drag an area, click a window, or take the whole screen; draw on it (pen, arrow, box, highlighter, hide/pixelate, 6 colours); **Enter** saves + copies, Ctrl+C copies, Ctrl+S saves. **C** picks a colour (hex to the clipboard), **V** records the screen or an area to mp4 (Print again stops; the bar shows a red timer). Also a CLI: `cry-shot --full --copy`, `--region X,Y,W,H` (screen pixels), `--window`, `--pick X,Y`, `--record 10` | none |
| `puddle` | file manager: places + bookmarks + drives, grid with picture thumbnails or list, breadcrumbs (click the empty part to type a path), filter / search inside, drag files onto folders (Ctrl = copy), cut/copy/paste (other apps can paste the files too), rename, trash with undo, Trash view with restore, open with, extract / compress, properties, open terminal here | none |
| `bleary` | image viewer: PNG, JPEG, WebP, GIF (animated), BMP, ICO, SVG; zoom at the cursor, pan, rotate, filmstrip, info, slideshow, fullscreen, copy, set as wallpaper, trash with undo | none |

An app counts as "configured" once its file exists. Skip writes the defaults, and Configure opens `crywm-setup --page <app>`.
If cry-bar or cry-notify is enabled, crywm doesn't autostart waybar or mako.

Cursor packs: Bibata Modern (Classic, Ice, Amber), Phinger, macOS, Catppuccin Mocha (Mauve, Dark), Nordzy, BreezeX Rosé Pine,
XCursor Pro, Fuchsia Pop and Banana. They're downloaded from the projects' GitHub releases into `~/.local/share/icons`.

## Build & install

```sh
extra/install.sh                 # builds, then installs everything to ~/.local (no root)
sudo extra/install.sh /usr/local # or system-wide
sudo install -Dm644 extra/crywm.desktop /usr/share/wayland-sessions/crywm.desktop   # for display managers
```

The repository is a Cargo workspace: `crates/crywm` (the compositor), `crates/crywm-setup`, `crates/cry-*`,
`crates/cry-shell` (egui on layer-shell, shared by the panels) and `crates/cry-common` (config, IPC, system readings).
crywm finds the cry apps next to its own binary first, then on `PATH`.

Requires: libseat (seatd or elogind/logind), libinput, mesa (gbm/egl), libudev, libxkbcommon.

## Run

| how | command |
|---|---|
| from a TTY | `crywm` |
| inside your current desktop (testing) | `crywm --nested` |
| open Settings | `crywm --settings` or `crywm-setup` |
| setup wizard | `crywm --setup` (inside crywm it just opens the window; from a TTY it starts crywm with it) |
| terminal tutorial | `crywm --setup-cli` |
| render with no screen (testing) | `crywm --headless 1600x900` (several monitors: `1600x900,1280x1024`) |
| validate the config | `crywm --check` |
| download wallpapers | `crywm --wallpapers` (lists packs), `crywm --wallpapers outrun mountain` |

On first start without a config, crywm writes defaults, launches, and opens the setup app.
On a TTY, logs go to `~/.local/state/crywm/crywm.log` (use `RUST_LOG=crywm=debug crywm` for more detail).

Emergency exit: **Ctrl+Alt+Backspace**. Switch to a VT: **Ctrl+Alt+F1…F12**.

## Default keys (`mod` = Super or Alt, chosen in the tutorial)

| keys | action |
|---|---|
| mod+Enter / mod+d | terminal / launcher |
| mod+q | close |
| mod+j / mod+k | focus next / prev |
| mod+shift+j / k | move window down / up |
| mod+space | promote to master |
| mod+h / mod+l | shrink / grow master |
| mod+t / g / s / c / m | tile / grid / dwindle / center / monocle |
| mod+Tab | cycle layout |
| mod+Left / mod+Right | previous / next workspace |
| mod+shift+space | toggle floating |
| mod+f | fullscreen |
| mod+1…9 / mod+shift+1…9 | switch workspace / send window there (on the monitor under the pointer) |
| mod+ctrl+arrows | move the focused window to the monitor in that direction |
| mod+left drag | move (a tiled window pops out to float) |
| mod+right drag | resize: a tiled window moves the split between master and stack and stays tiled |
| mod+w | next wallpaper |
| Print | cry-shot: area / window / screen / colour / record; Print again stops a recording |
| (bind `screenshot-now`) | the whole screen straight to ~/Pictures/Screenshots |
| mod+shift+r | reload config |
| mod+shift+e / mod+Escape | power menu (quits if cry-power is off) |
| volume / brightness keys | change them with the OSD |

## Config

`~/.config/crywm/config` is TOML, and every binding is editable:

```toml
[binds]
"mod+Return" = "terminal"
"mod+b" = "spawn firefox"
"mod+shift+s" = "spawn grim -g \"$(slurp)\" ~/shot.png"
```

Wallpapers:

```toml
[look]
wallpaper = "~/.local/share/crywm/wallpapers"   # a file or a folder ("" = gradient)
wallpaper_minutes = 30                          # rotate; 0 = never
active_gradient = "#c77dff"   # second border color ("" = solid)
gradient_spin = 0             # degrees per second
glow = true
shadow_size = 24
inactive_opacity = 1.0
dim_inactive = 0.0
open_animation = "pop"        # pop | fade | slide | none
workspace_animation = "slide" # slide | fade | none
curve = "smooth"              # smooth | spring | linear
smart_gaps = false
```

Monitors (names are connectors; `echo '{"cmd":"outputs"}' | socat - UNIX-CONNECT:$CRYWM_SOCK` lists them):

```toml
[[monitors]]
name = "eDP-1"
mode = "1920x1080@60"   # "" = the monitor's preferred mode
position = [0, 0]
primary = true          # the pointer starts here

[[monitors]]
name = "HDMI-A-1"
enabled = true
position = [1920, 0]    # leave out to place it automatically, right of the others
scale = 1.5             # 1.25, 1.5, 2 ... bigger everything on sharp screens (default 1)
```

Apps that know fractional scaling (GTK 4, Qt 6, Chromium/weep, Firefox, the cry apps) draw sharp at any
scale; older ones and X11 apps are scaled up and look a little soft.

Window rules (matched by substring):

```toml
[[rules]]
app_id = "pavucontrol"
float = true
size = [720, 480]

[[rules]]
app_id = "firefox"
workspace = 2
```

Files whose names describe cartoons or novelty pictures (cats, pens, logos...) are skipped when downloading and choosing wallpapers.
In the setup app, right-click a wallpaper to delete it.

Actions: `terminal`, `launcher`, `close`, `quit`, `reload`, `focus next|prev`, `swap next|prev`, `promote`,
`ratio +0.05|-0.05`, `layout tile|dwindle|grid|center|monocle|float|cycle`, `toggle-float`, `fullscreen`, `workspace N`,
`workspace next|prev`, `move-to-workspace N`, `move-to-monitor left|right|up|down`, `wallpaper next`, `screenshot`, `power`, `lock`, `volume +5|-5|mute|mic-mute`,
`brightness +5|-5`, `spawn <command>`.

IPC: `echo '{"cmd":"get"}' | socat - UNIX-CONNECT:$CRYWM_SOCK` returns workspaces and windows. `subscribe` streams changes,
`{"cmd":"action","action":"layout grid"}` runs any action, and `focus` / `close` / `workspace` take an id or number.

## weep (web browser)

`weep` is crywm's browser: Chromium's engine (via CEF) drawing into a crywm-styled window. On first start a
setup wizard asks for your search engine (DuckDuckGo, Brave, Startpage, Mojeek, Qwant, Ecosia, Bing, Google or
your own `…?q=%s` URL), privacy switches, new-tab shortcuts, accent / size / animations and a memory mode, then
shows the keys. Everything it asks can be changed later: type **`:settings`** in the address bar.

- tabs with the sites' real icons, animated; drag to reorder; right-click to pin, mute, duplicate, close others
- address bar suggestions from your bookmarks and history (kept only in `~/.local/share/weep`), and
  commands: `:settings`, `:history`, `:bookmarks`, `:downloads`, `:private`, `:clear`, `:wizard`, `:restart`, `:about`
- private tabs (`Ctrl+Shift+N`, `weep --private URL`): an in-memory profile, nothing written to disk, never saved
  in the session
- new-tab page: greeting, clock, search box, shortcut tiles with each site's real logo (fetched once straight
  from the site — never through an icon proxy that would learn your shortcuts), drifting aurora background (icons for the built-in engines and suggested sites ship with weep)
- bookmarks (`Ctrl+D` or the star), history page with search, downloads page, find in page, zoom
- tabs come back after a restart; background tabs you leave alone go to sleep and reload when opened
- `weep URL` / `weep :settings` while weep is open adds a tab to the running one

Privacy, out of the box (each switch is in `:settings` → Privacy):
- ads and trackers blocked (EasyList + EasyPrivacy, refreshed every 4 days into `~/.cache/weep`); the shield
  shows the count per page and can turn blocking off for one site if it breaks
- third-party cookies blocked, Do Not Track sent, HTTPS-only (plain http asks first), WebRTC can't reveal your IP;
  optional: JavaScript off, history off, clear everything on exit
- no Google account, sync, Safe Browsing lookups, search suggestions, Translate, crash reports, update or clock pings,
  autofill or password saving, Privacy Sandbox / Topics
- one call Chromium still makes at startup that weep can't switch off yet: an "AI mode eligibility" request
  to google.com (it carries no browsing data)
- cookies are encrypted with Chromium's built-in key (`--password-store=basic`) instead of a desktop keyring,
  so they're less protected on disk than in Chrome with GNOME Keyring / KWallet

Keys: `Ctrl+T` new tab, `Ctrl+Shift+N` private tab, `Ctrl+W` close, `Ctrl+Shift+T` reopen, `Ctrl+Tab` /
`Ctrl+1…9` switch, `Ctrl+L` address bar, `Ctrl+D` bookmark, `Ctrl+H` history, `Ctrl+J` downloads, `Ctrl+,`
settings, `Ctrl+F` find, `Ctrl+R` / `F5` reload, `Alt+←/→` back/forward, `Ctrl +/−/0` zoom, `F11` fullscreen,
`Ctrl+Shift+Del` delete cookies & history.

Memory, measured in weep's window with Wikipedia, GitHub and DuckDuckGo loaded (one in front):

| memory mode | 3 tabs loaded | what it does |
|---|---|---|
| Performance | ~530 MB | GPU drawing, tabs sleep after 30 min |
| Balanced (default) | ~520 MB | CPU drawing, tabs sleep after 5 min — ~400 MB once 2 of the 3 sleep |
| Saver | ~505 MB | one shared page process for all sites (less isolation), tabs sleep after 1 min |

`:settings` → Memory shows weep's live usage. `weep --mem-test URL…` measures pages without a window, and
`WEEP_MEM_AT=40 weep URL…` prints the windowed browser's usage after 40 s.

Building needs the CEF runtime (≈ 1.9 GB unpacked) in `third_party/cef/` — `extra/install.sh` then copies a
stripped copy (≈ 330 MB; English plus your `$LANG` locale, `WEEP_LOCALES=all` for every language) to
`<prefix>/lib/weep`. Chromium's sandbox is off for now (`chrome-sandbox` would need to be setuid root); sites
are still isolated in their own processes (except in Saver mode).

## X11 apps (XWayland)

When `Xwayland` is installed, crywm starts it at login and gives every app it launches `DISPLAY`, so X11-only
apps open as normal windows: tiled, floating for dialogs, moved with the same keys. `[general] autostart` waits
for it (up to 3 s). `CRYWM_NO_XWAYLAND=1` turns it off. Copy and paste works both ways between X11 and
Wayland apps.

## Not yet supported

Multi-GPU output.

**Screen sharing** (browsers, Discord, OBS, Zoom): crywm speaks wlr-screencopy, so install
`xdg-desktop-portal-wlr` and PipeWire. crywm sets `XDG_CURRENT_DESKTOP=crywm:wlroots` (which picks the wlr
portal), exports its display to D-Bus, and starts PipeWire at login if nothing else did
(`[general] start_audio = false` turns that off). `grim` and other wlroots screenshot tools work too.

**Night light**: Settings → System → Night light, or `[night] enabled = true, temperature = 4000,
from = "20:00", to = "07:00"`. Bind `night-light` to a key to toggle it. Real monitors only.

**Desktop styles** (setup wizard and Desktop → Components): *Full desktop* (every cry app, plus puddle,
bleary and weep as default apps), *Hybrid* (bar, notifications, launcher, OSD; no dock; your own apps) or
*Minimalist* (no bar or dock). **Default apps** (Apps → Default apps) edit `~/.config/mimeapps.list`.
Click the volume in the bar for output devices and play/pause/next for whatever's playing.

cry-bar shows a **system tray** (StatusNotifierItem: Discord, Steam, nm-applet ...; click = open,
right-click = the app's menu, scroll works). It appears on the right by itself; put `"tray"` in a module list
to place it somewhere else.

## Lock screen

`cry-lock` locks the session (ext-session-lock): blurred wallpaper, clock, password box on the focused monitor.
**mod+shift+L** (or the XF86ScreenSaver key, the power menu, `{"cmd":"action","action":"lock"}`) locks;
`[general] lock_after_minutes = 10` locks after idle time (Settings → System → Power). Video players that ask
for idle-inhibit hold it off, and `swayidle` works through ext-idle-notify.

While locked, crywm draws and sends input to nothing but the lock screen — no windows, bar or notifications,
and keybinds (even quit) are off except VT switching. If cry-lock crashes or is killed the screen stays black
and locked; press any key and a new cry-lock starts. Passwords go through PAM: `/etc/pam.d/cry-lock` if it
exists, else `swaylock`, else `login` (create one with `echo 'auth include login' | sudo tee /etc/pam.d/cry-lock`).
Note that `pam_faillock` counts wrong passwords here like at the login prompt.
