#!/bin/sh
# gna -- a notification daemon for the desktop
#
# SPDX-License-Identifier: MIT
# Copyright © Josep Bigorra <jjbigorra@gmail.com>
#
# The one way of starting Gná that works everywhere: the session starts it,
# the way the session starts everything else.  Source this file from a session
# script, or copy the line into the compositor's own startup.
#
#   # sway
#   exec gna
#
#   # Hyprland
#   exec-once = gna
#
#   # niri
#   spawn-at-startup "gna"
#
# Nothing here needs a service manager: gna asks for the session bus, takes
# org.freedesktop.Notifications when nothing else holds it, and stays resident.
# If another daemon already owns the name, gna says so on stderr and keeps its
# own store instead of fighting for it.

if ! command -v gna >/dev/null 2>&1; then
	printf 'gna: not on PATH\n' >&2
	exit 1
fi

# A session bus is the only thing gna needs from the environment.  Every
# compositor session has one; a bare tty does not, which is the one case worth
# saying out loud rather than watching the daemon fail to take its name.
if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then
	printf 'gna: no DBUS_SESSION_BUS_ADDRESS; start a session bus first\n' >&2
	exit 1
fi

exec gna "$@"
