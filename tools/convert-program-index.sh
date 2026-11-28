#!/usr/bin/env bash

# busybox: shadows the real tools
# fltk*: ships dozens of demo programs with generic names (tree, browser, ...)
excluded_packages="'busybox'"

sql_filter="system = '$2-linux'"
sql_filter+=" AND package NOT IN ($excluded_packages)"
sql_filter+=" AND package NOT LIKE 'fltk%'"
sql_filter+=" AND name NOT LIKE 'nix%'"

sqlite3 -csv "$1" "SELECT name, package FROM Programs
WHERE $sql_filter
GROUP by name, package
ORDER by name, package;"
