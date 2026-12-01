#!/usr/bin/env bash
# gna -- a notification daemon for the desktop
#
# SPDX-License-Identifier: MIT
# Copyright © Josep Bigorra <jjbigorra@gmail.com>
#
# Record the demo GIF the README opens with.
#
#   scripts/record-demo.sh [OUTPUT] [SECONDS]
#
# It runs in a live Wayland session and needs grim, mpv and ImageMagick.  The
# demo is captured from the daemon itself: a flat backdrop is shown fullscreen
# (mpv), Gná runs with a temporary settings file, notifications are sent over
# D-Bus, and frames are taken with grim.  The backdrop is why the recording
# shows nothing of the desktop it was made on — the toasts and the centre are
# the only real thing in it, which is the point.
#
# Nothing here touches your settings: the demo configuration and the history
# live in a temporary directory and are removed when the recording is done.

set -uo pipefail
unset CDPATH

# A daemon started on the session's own bus would be forwarded to the one you
# are already running (Gná is a single instance), and the recording would then
# be of *your* desktop with no demo in it.  Give the demo a bus of its own.
if [ -z "${GNA_DEMO_BUS:-}" ] && command -v dbus-run-session >/dev/null 2>&1; then
  GNA_DEMO_BUS=1 exec dbus-run-session -- "$0" "$@"
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."
root=$PWD
output=${1:-$root/assets/gna-demo.gif}
seconds=${2:-6}

for tool in grim mpv magick gdbus; do
  command -v "$tool" >/dev/null 2>&1 || {
    printf 'record-demo: %s is missing\n' "$tool" >&2
    exit 1
  }
done

work=$(mktemp -d)
player=
daemon=
cleanup() {
  [ -n "$daemon" ] && kill "$daemon" 2>/dev/null
  [ -n "$player" ] && kill "$player" 2>/dev/null
  rm -rf "$work"
}
trap cleanup EXIT
mkdir -p "$work/frames"

# A flat backdrop with the wordmark, small enough to compress well: a gradient
# dithers, and a dithered GIF is four times the size for no more demo.
magick -size 2256x1503 xc:'#0e1016' \
  -fill '#171b26' -draw "rectangle 0,0 2256,140" \
  -fill '#1b2030' -pointsize 260 -font DejaVu-Sans -gravity center -annotate +0+0 'Gná' \
  -fill '#0e1016' -pointsize 260 -gravity center -annotate +4+4 'Gná' \
  "$work/backdrop.png"

cat >"$work/settings.scm" <<'SCHEME'
(use-modules (gna config))

(gna! #:foreground "#eef1f8"
      #:background "rgba(22, 26, 36, 0.92)"
      #:accent "#7aa2f7"
      #:border-color "rgba(140, 170, 220, 0.20)"
      #:radius 16
      #:font "Work Sans"
      #:font-size "11pt"
      #:timeout 60000
      #:max-toasts 3
      #:max-history 50
      #:toast-width 760
      #:panel-width 620
      #:margin 24
      #:position 'top-right
      #:coalesce-window 2000
      #:rules (list (gna-rule #:app-name "Chat" #:timeout 7000)))
SCHEME

notify() {
  gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.Notify \
    "$1" 0 "$4" "$2" "$3" "$5" "$6" "$7" >/dev/null
}

# The recording is driven by frames, not by a clock: grim takes about a quarter
# of a second per capture, so anything that slept for a fixed time would end up
# with the events bunched into the first second.
wait_frames() {
  while [ "$(find "$work/frames" -name 'f*.png' | wc -l)" -lt "$1" ]; do sleep 0.05; done
}

mpv --really-quiet --no-config --fs --loop=inf --no-audio --no-osc \
    --no-input-default-bindings --no-border "$work/backdrop.png" \
    >"$work/mpv.log" 2>&1 &
player=$!
sleep 3

# The backdrop is the whole reason the recording shows nothing of the desktop
# it was made on.  A player that died is a recording of somebody's mail client,
# so this refuses to go on rather than ship one.
if ! kill -0 "$player" 2>/dev/null; then
  printf 'record-demo: the backdrop player did not start:\n' >&2
  cat "$work/mpv.log" >&2
  exit 1
fi

GNA_SCHEME_DIR=$root/scheme XDG_STATE_HOME=$work/state \
  "$root/target/debug/gna" --config "$work/settings.scm" >"$work/gna.log" 2>&1 &
daemon=$!
sleep 4

if ! kill -0 "$daemon" 2>/dev/null; then
  printf 'record-demo: gna did not start:\n' >&2
  cat "$work/gna.log" >&2
  exit 1
fi

frames=$((seconds * 10))
( for i in $(seq -w 0 $((frames - 1))); do
    grim -s 0.6 "$work/frames/f$i.png"
    sleep 0.02
  done ) &
capture=$!

wait_frames 4
notify "Downloads" "Downloading updates" "gnu-tarball.tar.gz" "folder-download" "[]" '{"value": <uint32 62>}' 60000
wait_frames 14
notify "Mail" "New message" "ana@example.org — see you at 18:00" "mail-unread" \
  '["default", "Open", "later", "Later"]' '{}' 60000
wait_frames 24
for _ in 1 2 3 4; do
  notify "Chat" "hello world" "sent four times in one second" "user-available" '[]' '{}' 60000
done
wait_frames 40
"$root/target/debug/gna" --show >/dev/null 2>&1
wait "$capture"
kill "$daemon" "$player" 2>/dev/null
wait 2>/dev/null

magick "$work"/frames/f*.png -delay 8 -loop 0 -colors 96 -layers Optimize "$output"
printf 'record-demo: wrote %s (%s)\n' "$output" "$(du -h "$output" | cut -f1)"
