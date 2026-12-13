#
# spec file for package gna
#
# Copyright (c) 2026 SUSE LLC and contributors
#
# All modifications and additions to the file contributed by third parties
# remain the property of their copyright owners, unless otherwise agreed
# upon. The license for this file, and modifications and additions to the
# file, is the same license as for the pristine package itself (unless the
# license for the pristine package is not an Open Source License, in which
# case the license is the MIT License). An "Open Source License" is a
# license that conforms to the Open Source Definition (Version 1.9)
# published by the Open Source Initiative.

# Please submit bugfixes or comments via http://bugs.opensuse.org/
#

Name:           gna
Version:        0.9.0
Release:        0
Summary:        Notification daemon and centre in Rust, GTK4 and GNU Guile Scheme
License:        MIT
URL:            https://github.com/jjba23/gna
Source0:        %{name}-%{version}.tar.gz
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  pkgconfig
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(gtk4-layer-shell-0)
BuildRequires:  pkgconfig(guile-3.0)
BuildRequires:  rust
# The shared libraries are rpm's to name: its ELF dependency generator
# writes the soname requires, and the package that provides one is called
# libgtk-4-1 on openSUSE and gtk4 on Fedora.  The two here are the
# runtime pieces that carry no soname.
Requires:       guile
Requires:       hicolor-icon-theme

%description
Gna owns org.freedesktop.Notifications: it draws the transient toasts, stores
the history, groups it by application and opens a notification centre, all on
GTK4 layer-shell surfaces.

Its behaviour -- the corner, the timeout, the grouping rules, the stylesheet --
is described in a GNU Guile Scheme settings file that Gna evaluates itself with
libguile.  It belongs to no shell, bar or desktop environment: it is one
program that needs a session bus, and it reports rather than fights when
another daemon already holds the notification name.

%prep
%autosetup

%build
# rpm 4.20 and later extract into a per-package build directory and leave
# the working directory there; older versions leave it one level above.
[ -d %{name}-%{version} ] && cd %{name}-%{version} || true

# `cargo build' fetches crates.io, which an OBS build cannot reach: vendor the
# registry (the cargo_vendor service, or cargo vendor plus a .cargo/config.toml
# source replacement) and add --offline to this command and to %check.
cargo build --release --locked --bin gna

%check
# rpm 4.20 and later extract into a per-package build directory and leave
# the working directory there; older versions leave it one level above.
[ -d %{name}-%{version} ] && cd %{name}-%{version} || true

# The tests find the source tree's scheme/ through the debug build's
# manifest directory; spell the path out for Guile as well, so the check
# does not depend on which profile the test binary was built with.
export GUILE_LOAD_PATH="$PWD/scheme${GUILE_LOAD_PATH:+:$GUILE_LOAD_PATH}"
cargo test --locked

%install
# rpm 4.20 and later extract into a per-package build directory and leave
# the working directory there; older versions leave it one level above.
[ -d %{name}-%{version} ] && cd %{name}-%{version} || true

# One installer for every recipe: scripts/install.sh stages the binary, the
# (gna config) settings language, the documents, the logo and the licence.  It
# writes no unit file and no D-Bus service file: starting Gna is the session's
# decision, and so is which daemon holds the notification name.
scripts/install.sh --prefix /usr --destdir %{buildroot} --no-build

%files
%license %{_datadir}/licenses/%{name}/LICENSE
%{_datadir}/doc/%{name}
%{_bindir}/gna
%dir %{_datadir}/guile
%dir %{_datadir}/guile/site
%dir %{_datadir}/guile/site/3.0
%{_datadir}/guile/site/3.0/gna

%changelog
* Sun Dec 13 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.9.0
- A card is capped at the width the settings ask for -- toasts and the centre are 440 px by default, and nothing a client sends widens one -- the toast countdown bar is off unless #:toast-progress? #t asks for it, and the corner no longer leaves a blurred ghost when a notification changes or leaves.
* Wed Dec 02 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.8.1
- Builds against Guix master at ecbebf72; nothing else changed.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.8.0
- HUDs: the small square card macOS draws when brightness or volume moves, drawn
  by Gna itself with an icon, a level and a name. `gna --hud brightness 40`,
  `gna --hud volume 65 AirPods`, `gna --hud microphone mute` or ShowHud on the
  control interface ask for one; #:hud-position, #:hud-size, #:hud-timeout and
  #:no-hud? configure it. A HUD is not a notification: it is never stored, never
  suppressed by do-not-disturb and never plays a sound. The daemon answers a
  do-not-disturb change and an explicit reload with one as well.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.7.2
- A package build's test no longer asserts the path a sound resolves to on the machine it runs on: a development build looks for its own assets/sounds before the system directories, and the test accepts any existing chime.wav.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.7.1
- `#:sound "~/coin.wav"` now expands the home directory, which is what the manual
  has shown since 0.7.0 and what a settings file means by it; a `~` anywhere else
  stays a character in a file name.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.7.0
- Notification sounds, off by default, silent for low urgency, and never more
  often than a configurable interval: a shipped chime and bell (generated, no
  audio library), any file, the player the session already has, and per-rule
  sound or mute. Identical notifications now fold into one inside a configurable
  window, with a count badge, so five "hello world"s in a second are one card.
  The README opens with a demo recorded from the daemon itself.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.6.0
- The layout is configurable: #:toast-width, #:panel-width, #:margin, #:layer,
  #:output (by connector) and top-center/bottom-center positions, all applied to
  a running daemon on save. The tree is split along its seams: the settings value
  tree is a plain enum in src/scheme.rs, the stylesheet is src/stylesheet.rs, and
  Cargo features guile and layer-shell make libguile and gtk4-layer-shell
  optional, each combination tested. The Debian package no longer recommends
  dbus-user-session (which pulls systemd in) but a bus implementation, and
  contrib/ carries session-start, dinit, runit, s6 and (also) a systemd unit as
  documents: gna needs a session bus and a compositor, nothing else.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.5.0
- Rules a settings file writes: criteria on application, desktop entry, summary,
  body, category, urgency, transience and actionability, with shell-style globs,
  deciding to ignore, re-time, stick, re-urge or make transient; a control
  interface and CLI (--count, --list, --dnd, --dismiss, --close-all, --restore,
  --reload) in the shape dunstctl and makoctl have; the resident, value and
  x-dunst-stack-tag hints; and toast mouse buttons. The README now compares Gn??
  with mako and dunst honestly, including what they do that it does not.
* Tue Dec 01 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.4.1
- Paint each toast with the configured surface, so #:background, #:opacity,
  #:border-color and #:radius reach the corner as well as the centre; round
  cards, tiles and controls from #:radius; and remove the clipped drop shadow,
  the theme's window fill and the one-sided borders that left hard rectangles
  around the corners. Only the toast that arrives fades in, and a stylesheet of
  your own now wins over the generated surfaces.
* Mon Nov 30 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.4.0
- New upstream release: a notification centre with persistent, private history,
  search, application chips, folding groups, read state, inline images and a
  centred empty state; transient notices close when their toast is gone
* Mon Nov 30 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.3.4
- New upstream release: the badges are the crystal-glass set of ggg 2.4.0, so
  only the badge copies changed; no runtime code changed
* Sun Nov 29 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.3.3
- New upstream release: the container harness builds and installs the package
  on Void Linux with xbps-src, and checks the Debian package harder
* Sun Nov 29 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.3.2
- New upstream release: the packaging fixes the container runs turned up
- Find the source directory on rpm 4.20 and later, and give %check the source
  tree's scheme/ directory
- Name no libraries here: rpm's ELF generator writes the soname requires
* Sun Nov 29 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.3.1
- New upstream release: packaging for six distributions
- packaging/ carries the debhelper source package, the xbps-src template, the
  PKGBUILD and this spec, and all four stage the tree scripts/install.sh
  produces
- scripts/distro-build.sh builds each recipe in its distribution's container
* Sun Nov 29 2026 Josep Bigorra <jjbigorra@gmail.com> - 0.3.0
- Initial package: the daemon, the (gna config) settings language and the
  notification centre, staged by scripts/install.sh
