#!/bin/sh
# first line shows in the bar, second line is the tooltip
# set a place with WEATHER_PLACE in your environment (a city name), or it guesses from your connection
place=$(printf '%s' "${WEATHER_PLACE:-}" | sed 's/ /+/g')
now=$(curl -fs --max-time 8 "https://wttr.in/${place}?format=%c%t" 2>/dev/null | tr -d '+')
if [ -z "$now" ]; then
    echo "no weather"
    echo "couldn't reach wttr.in"
    exit 0
fi
echo "$now" | sed 's/  */ /g'
curl -fs --max-time 8 "https://wttr.in/${place}?format=%l:+%C,+feels+like+%f,+wind+%w" 2>/dev/null | tr -d '+' || echo "wttr.in"
