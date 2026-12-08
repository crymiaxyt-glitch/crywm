# submit a plugin

anyone can add a plugin to the crywm plugin store with a pull request
it shows up for everyone once its merged

## kinds

| kind | what | runs code |
|---|---|---|
| theme | colours for borders panels and menus | no |
| wallpapers | a pack of images | no |
| preset | a look like gaps borders corners shadows | no |
| bar-module | a script whose output shows in the bar | yes |
| script | a program crywm keeps running that can react to windows and workspaces | yes |
| launcher | answers when you type its keyword in the launcher | yes |

plugins that run code get a red badge and people have to confirm before installing so keep them short and readable

## how

1. fork this repo
2. make a folder in `store/plugins` named after your plugin like `store/plugins/rainy-day` (that name is its id so just pick something nobody used yet)
3. put a `plugin.toml` in it plus any files it needs
4. run `python3 store/build_index.py` it checks everything and updates `store/index.json` (it also fixes the folder name if you used spaces or capitals)
5. commit both and open a pull request

## plugin.toml

every plugin has these

```toml
name = "Rainy Day"
author = "your github name"
description = "one short line"
kind = "theme"
version = "1"
```

### theme

```toml
[theme]
active = "#ffb38a"    # focused border and accent
inactive = "#3a2f2a"  # unfocused border
bg = "#211a17"        # background
bg2 = "#120e0c"       # darker background for panels
accent2 = "#ff7a90"   # second accent for gradients
```

### preset

any setting from the `[look]` part of the crywm config

```toml
[look]
gaps = 16
radius = 18
shadows = true
```

### wallpapers

no extra table just put the images next to `plugin.toml` (png jpg webp up to 12 MB each)

### bar-module

```toml
[run]
exec = "weather.sh"   # your script in the same folder
interval = 600        # seconds between runs
click = "xdg-open https://wttr.in"   # optional command when clicked
```

the first line your script prints shows in the bar and the second line is the tooltip
it gets 10 seconds to answer

### script

```toml
[run]
exec = "my-script.py"
```

crywm starts it at login and restarts it if it crashes
talk to crywm over the unix socket in `$CRYWM_SOCK` one json object per line

```
{"cmd":"subscribe"}                       then you get {"event":"state",...} on every change
{"cmd":"action","action":"layout grid"}   anything you can bind to a key
{"cmd":"workspace","n":2}
{"cmd":"focus","id":3}  {"cmd":"close","id":3}
```

look at `plugins/auto-grid` for a full example

### launcher

```toml
[run]
exec = "emoji.py"
keyword = "em"
```

when someone types `em smile` in the launcher your script runs with `smile` as its argument
print one result per line

```
title<TAB>subtitle<TAB>action
```

action is `copy:TEXT` or `open:URL` or `run:COMMAND` and if you leave it out the title gets copied
it gets 5 seconds to answer

## rules

- only images you made or are allowed to share
- scripts can be sh python js ruby perl or lua and must only use their own folder
- no downloading and running other code no hiding what it does
- every pull request gets read before its merged

## likes and featured

every plugin gets a page on github called `likes: <id>` (made for you after your plugin is merged). a 👍 on it is a like and sniffle sorts community plugins by likes

plugins made by the crywm team show as featured at the top. you can't mark your own plugin featured, and anyone can turn the featured row off in sniffle to see only community plugins
