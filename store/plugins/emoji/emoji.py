#!/usr/bin/env python3
# cry-launcher plugin: "em smile" -> lines of  emoji<TAB>name<TAB>copy:emoji
import sys

EMOJI = [
    ("😀", "grinning face happy smile"), ("😂", "joy laugh crying tears"), ("🥲", "smile tear"),
    ("😭", "sob crying loud"), ("😢", "cry sad tear"), ("🥺", "pleading puppy eyes"),
    ("😍", "heart eyes love"), ("😎", "cool sunglasses"), ("🤔", "thinking hmm"),
    ("😴", "sleep tired zzz"), ("😡", "angry mad rage"), ("🤯", "mind blown exploding"),
    ("😱", "scream shock"), ("🙃", "upside down"), ("😉", "wink"), ("😇", "angel halo"),
    ("🤡", "clown"), ("💀", "skull dead lol"), ("👻", "ghost"), ("👽", "alien"),
    ("🤖", "robot bot"), ("💩", "poop"), ("👍", "thumbs up yes ok"), ("👎", "thumbs down no"),
    ("👏", "clap applause"), ("🙏", "pray please thanks"), ("💪", "muscle strong flex"),
    ("👀", "eyes look"), ("🫡", "salute"), ("🤝", "handshake deal"), ("✌️", "peace victory"),
    ("❤️", "red heart love"), ("💔", "broken heart"), ("💜", "purple heart"), ("🖤", "black heart"),
    ("🔥", "fire lit hot"), ("✨", "sparkles shiny"), ("⭐", "star"), ("🌙", "moon night"),
    ("☀️", "sun sunny"), ("🌧️", "rain cloud"), ("❄️", "snow cold"), ("🌈", "rainbow"),
    ("💧", "droplet tear water"), ("🌊", "wave ocean"), ("🌸", "cherry blossom flower"),
    ("🍕", "pizza food"), ("🍔", "burger food"), ("☕", "coffee tea"), ("🍵", "matcha tea"),
    ("🎉", "party tada celebrate"), ("🎮", "game controller gaming"), ("🎵", "music note"),
    ("💻", "laptop computer"), ("🐧", "penguin linux"), ("🦀", "crab rust"), ("🐍", "snake python"),
    ("🚀", "rocket launch ship"), ("⚡", "zap lightning fast"), ("✅", "check done yes"),
    ("❌", "cross no wrong"), ("⚠️", "warning"), ("💯", "hundred perfect"), ("🗿", "moai stone"),
]

q = " ".join(sys.argv[1:]).strip().lower()
for e, names in EMOJI:
    if not q or all(w in names for w in q.split()):
        print(f"{e}\t{names.split()[0]}\tcopy:{e}")
