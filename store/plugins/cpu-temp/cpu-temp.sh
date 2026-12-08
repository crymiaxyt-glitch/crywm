#!/bin/sh
# first line shows in the bar, second line is the tooltip
best=""
best_name=""
for h in /sys/class/hwmon/hwmon*; do
    name=$(cat "$h/name" 2>/dev/null)
    case "$name" in coretemp|k10temp|zenpower|cpu_thermal|acpitz) ;; *) continue ;; esac
    for t in "$h"/temp*_input; do
        [ -r "$t" ] || continue
        v=$(cat "$t")
        if [ -z "$best" ] || [ "$v" -gt "$best" ]; then best=$v; best_name=$name; fi
    done
done
if [ -z "$best" ]; then
    # fall back to the thermal zones
    for z in /sys/class/thermal/thermal_zone*/temp; do
        v=$(cat "$z" 2>/dev/null) || continue
        if [ -z "$best" ] || [ "$v" -gt "$best" ]; then best=$v; best_name=$(cat "${z%/temp}/type"); fi
    done
fi
[ -z "$best" ] && { echo "no sensor"; echo "couldn't find a temperature sensor"; exit 0; }
echo "$((best / 1000))°C"
echo "hottest: $best_name"
