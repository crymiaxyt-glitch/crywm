# submit a plugin

anyone can add a plugin to the crywm plugin store with a pull request

## what a plugin can be

- **theme** colours for borders panels and menus
- **wallpapers** a pack of images
- **preset** a look (gaps borders corners shadows)

plugins are content only no scripts and no programs so installing one can never run code

## how

1. fork this repo
2. make a folder `store/plugins/your-plugin-id` (lowercase letters digits and -)
3. put a `plugin.toml` in it like one of these

theme
```toml
id = "your-plugin-id"
name = "Your Theme"
author = "your github name"
description = "one short line"
kind = "theme"
version = "1"

[theme]
active = "#ffb38a"    # focused border and accent
inactive = "#3a2f2a"  # unfocused border
bg = "#211a17"        # background
bg2 = "#120e0c"       # darker background for panels
accent2 = "#ff7a90"   # second accent for gradients
```

preset
```toml
id = "your-plugin-id"
name = "Your Preset"
author = "your github name"
description = "one short line"
kind = "preset"
version = "1"

[look]
gaps = 16
radius = 18
shadows = true
```

wallpapers: `kind = "wallpapers"` and put the images (png jpg webp, max 12 MB each) next to `plugin.toml`

4. run `python3 store/build_index.py` it checks your plugin and updates `store/index.json`
5. commit both and open a pull request

only images you made or are allowed to share please
