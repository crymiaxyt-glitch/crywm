#!/usr/bin/env python3
# cry-launcher plugin: "def serendipity" -> meanings, Enter copies one
# uses the free dictionaryapi.dev
import json, sys, urllib.parse, urllib.request

word = " ".join(sys.argv[1:]).strip()
if not word:
    print("type a word\tlike: def serendipity\tcopy:")
    sys.exit()
try:
    url = "https://api.dictionaryapi.dev/api/v2/entries/en/" + urllib.parse.quote(word)
    with urllib.request.urlopen(url, timeout=4) as r:
        data = json.load(r)
except Exception:
    print(f"no meaning found for {word}\tcheck the spelling\tcopy:{word}")
    sys.exit()
shown = 0
for entry in data:
    for m in entry.get("meanings", []):
        part = m.get("partOfSpeech", "")
        for d in m.get("definitions", [])[:3]:
            text = d.get("definition", "").replace("\t", " ").replace("\n", " ")
            print(f"{text}\t{word} · {part}\tcopy:{text}")
            shown += 1
            if shown >= 8:
                sys.exit()
