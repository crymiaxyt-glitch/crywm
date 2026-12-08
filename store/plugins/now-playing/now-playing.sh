#!/bin/sh
# first line shows in the bar, second line is the tooltip
command -v playerctl >/dev/null 2>&1 || { echo "♪ ?"; echo "install playerctl to see what's playing"; exit 0; }
status=$(playerctl status 2>/dev/null)
[ -z "$status" ] || [ "$status" = "Stopped" ] && { echo "♪ nothing"; echo "nothing is playing"; exit 0; }
title=$(playerctl metadata title 2>/dev/null)
artist=$(playerctl metadata artist 2>/dev/null)
icon="▶"
[ "$status" = "Paused" ] && icon="⏸"
line="$title"
[ -n "$artist" ] && line="$artist – $title"
# keep the bar tidy
short=$(printf '%s' "$line" | cut -c1-40)
[ "$short" != "$line" ] && short="$short…"
echo "$icon $short"
echo "$line ($(playerctl -l 2>/dev/null | head -1))"
