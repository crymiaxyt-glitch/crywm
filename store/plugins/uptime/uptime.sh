#!/bin/sh
# first line shows in the bar, second line is the tooltip
up=$(uptime -p 2>/dev/null | sed 's/^up //; s/ hours\?/h/; s/ minutes\?/m/; s/ days\?/d/; s/,//g')
echo "up ${up:-?}"
echo "since $(uptime -s 2>/dev/null)"
