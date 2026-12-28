#!/bin/sh
# Healthy: the last dump worked and there is one from the last 26 hours.
[ ! -e /backups/failed ] && find /backups -name 'data2dash-*.dump' -mmin -1560 | grep -q .
