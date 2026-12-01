//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! Notification sounds: finding one, choosing who plays it, and not letting it
//! become noise.
//!
//! Gná carries no audio library.  Playing a sound is a job for the player the
//! session already has — PipeWire, PulseAudio, ALSA, GStreamer, mpv — and the
//! cost of adding one in-process would be a dependency list this project is
//! deliberately keeping short.  So this module does three small things: it finds
//! the file a settings file named (including the two sounds Gná ships), it knows
//! the argument each common player wants, and it debounces.
//!
//! Spawning is asynchronous: a notification must never wait for a sound, and a
//! player that hangs must never hold up the daemon.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gtk::gio;
use gtk4 as gtk;

/// The players Gná knows how to invoke, most preferred first.  A settings file
/// may also name a program of its own; it is then run with the file as its only
/// argument.
pub const PLAYERS: &[&str] = &[
    "pw-play",
    "paplay",
    "canberra-gtk-play",
    "ffplay",
    "mpv",
    "aplay",
    "ogg123",
    "play",
];

/// The file a `#:sound` value names, resolved to something a player can open.
///
/// An absolute path is itself; a path with a separator is relative to the
/// settings file that named it (the same rule `#:style-css` follows); a bare
/// name is looked up in the sounds Gná ships and then in the directories a
/// distribution would install them to.
pub fn resolve(name: &str, config: Option<&Path>) -> Option<PathBuf> {
    // `~/x` is what a person writes in a settings file, and nothing expands it
    // for us: the one shell-ism worth having, because the alternative is a
    // warning about a file the user can see with their own eyes.
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    let expanded = expand(name, home.as_deref());
    let candidate = expanded.as_deref().unwrap_or(Path::new(name));

    if candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_owned());
    }

    if name.contains('/') {
        let base = config.and_then(Path::parent)?;
        let path = base.join(candidate);

        return path.is_file().then_some(path);
    }

    let file = if candidate.extension().is_some() {
        candidate.to_owned()
    } else {
        candidate.with_extension("wav")
    };

    sound_directories()
        .into_iter()
        .map(|directory| directory.join(&file))
        .find(|path| path.is_file())
}

/// `~/rest` under `home`, when the name asks for it.  A `~` anywhere else is
/// just a character in a file name.
fn expand(name: &str, home: Option<&Path>) -> Option<PathBuf> {
    let rest = name.strip_prefix("~/")?;

    Some(home?.join(rest))
}

/// Where the shipped sounds live, most specific first.  The checkout comes last
/// and only in a debug build, exactly as the Scheme module does: a packaged
/// daemon never reads the working directory.
pub fn sound_directories() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(directory) = std::env::var_os("GNA_SOUND_DIR").filter(|value| !value.is_empty()) {
        candidates.push(PathBuf::from(directory));
    }

    if let Ok(executable) = std::env::current_exe()
        && let Some(bin) = executable.parent()
        && let Some(prefix) = bin.parent()
    {
        candidates.push(prefix.join("share/gna/sounds"));
    }

    // A development build finds the checkout's own sounds, which is where they
    // are written, and before any installed copy: a test or a session that runs
    // from the checkout must hear the sounds this tree ships, not the ones a
    // package installed months ago.  The same order `scheme_paths` keeps.
    #[cfg(debug_assertions)]
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/sounds"));

    candidates.push(PathBuf::from("/usr/local/share/gna/sounds"));
    candidates.push(PathBuf::from("/usr/share/gna/sounds"));

    let mut directories = Vec::new();

    for candidate in candidates {
        if candidate.is_dir() && !directories.contains(&candidate) {
            directories.push(candidate);
        }
    }

    directories
}

/// One way of playing a file: the program, and the arguments that go before the
/// path.  `None` means the name is neither a known player nor a program that is
/// there to run.
pub fn command(player: &str, file: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let mut arguments: Vec<OsString> = match player {
        "pw-play" | "paplay" | "aplay" | "play" => vec![player.into()],
        "canberra-gtk-play" => vec![player.into(), "-f".into()],
        "ffplay" => vec![
            player.into(),
            "-nodisp".into(),
            "-autoexit".into(),
            "-loglevel".into(),
            "quiet".into(),
        ],
        "mpv" => vec![player.into(), "--no-video".into(), "--really-quiet".into()],
        "ogg123" => vec![player.into(), "-q".into()],
        // A program of the settings file's own: it is run as `program FILE`.
        custom => vec![custom.into()],
    };
    let program = PathBuf::from(arguments.remove(0));
    let program = if program.components().count() > 1 {
        program
    } else {
        find(program.to_str()?)?
    };

    arguments.push(file.as_os_str().to_owned());

    Some((program, arguments))
}

/// A program on `PATH`, the way a shell would find one.
fn find(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;

    for directory in std::env::split_paths(&path) {
        let candidate = directory.join(program);

        if candidate.is_file() && is_executable(&candidate) {
            return Some(candidate);
        }
    }

    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    true
}

/// Which player will actually be used: the one the settings named, or the first
/// one of [`PLAYERS`] that is installed.  Answering `None` is not an error — it
/// is a session with no player, and the sound is skipped rather than reported
/// once per notification.
pub fn player(configured: Option<&str>) -> Option<String> {
    if let Some(name) = configured {
        return command(name, Path::new("x")).map(|_| name.to_owned());
    }

    PLAYERS
        .iter()
        .find(|name| command(name, Path::new("x")).is_some())
        .map(|name| (*name).to_owned())
}

/// Play `file` with `configured`, or with the first player installed.  The
/// child is spawned and reaped in the background: a notification never waits
/// for a sound, and a player that hangs never holds up the daemon.
pub fn play(file: &Path, configured: Option<&str>) -> Result<String, String> {
    let name = player(configured)
        .ok_or_else(|| "no sound player is installed (try pw-play or paplay)".to_owned())?;
    let (program, arguments) =
        command(&name, file).ok_or_else(|| format!("{name} is not installed or not executable"))?;
    let mut argv: Vec<OsString> = Vec::with_capacity(arguments.len() + 1);

    argv.push(program.into_os_string());
    argv.extend(arguments);

    let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|argument| argument.as_os_str()).collect();
    let process = gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE)
        .map_err(|error| format!("could not run {name}: {error}"))?;
    let reported = name.clone();

    process.wait_check_async(None::<&gio::Cancellable>, move |result| {
        if let Err(error) = result {
            eprintln!("gna: the sound player {reported} failed: {error}");
        }
    });

    Ok(name)
}

/// Whether a sound is due: at most one per `interval`, so a burst of
/// notifications is one sound and not five.
pub fn due(last: Option<Instant>, now: Instant, interval: Duration) -> bool {
    match last {
        Some(last) => now.duration_since(last) >= interval,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{command, due, player, resolve, sound_directories};
    use std::path::Path;
    use std::time::{Duration, Instant};

    #[test]
    fn a_known_player_gets_the_arguments_it_understands() {
        // `command` looks the program up on PATH, so a test of the argument
        // shape asks for a program that exists everywhere: the shell.
        let (program, arguments) = command("/bin/sh", Path::new("/tmp/a.wav")).expect("a program");
        let arguments: Vec<String> = arguments
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();

        assert_eq!(program, Path::new("/bin/sh"));
        assert_eq!(arguments, ["/tmp/a.wav"]);
    }

    #[test]
    fn a_named_player_is_its_own_argv_zero() {
        let (program, arguments) = command("pw-play", Path::new("/tmp/a.wav")).expect("known");

        assert!(program.ends_with("pw-play"));
        assert_eq!(arguments, [std::ffi::OsString::from("/tmp/a.wav")]);
    }

    #[test]
    fn a_bare_name_is_not_a_program() {
        assert!(command("not-a-player-anyone-has", Path::new("/tmp/a.wav")).is_none());
        assert!(player(Some("not-a-player-anyone-has")).is_none());
    }

    #[test]
    fn a_sound_resolves_from_an_absolute_path() {
        let file = tempfile::NamedTempFile::new().expect("a temporary file");
        let path = file.path().to_string_lossy().into_owned();

        assert_eq!(resolve(&path, None), Some(file.path().to_owned()));
    }

    #[test]
    fn a_sound_resolves_beside_the_settings_that_named_it() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let sounds = directory.path().join("sounds");
        std::fs::create_dir(&sounds).expect("a directory");
        std::fs::write(sounds.join("alert.wav"), b"not really audio").expect("a file");
        let config = directory.path().join("settings.scm");

        assert_eq!(
            resolve("sounds/alert.wav", Some(&config)),
            Some(sounds.join("alert.wav"))
        );
        // A path that is not there is not a sound: the daemon warns once and
        // stays silent rather than handing a player a file it cannot open.
        assert_eq!(resolve("sounds/missing.wav", Some(&config)), None);
    }

    #[test]
    fn a_sound_that_is_not_there_is_not_a_sound() {
        assert_eq!(resolve("/nowhere/at/all.wav", None), None);
    }

    #[test]
    fn a_home_relative_name_is_expanded() {
        let home = Path::new("/home/someone");

        assert_eq!(
            super::expand("~/coin.wav", Some(home)),
            Some(home.join("coin.wav"))
        );
        // A `~` that is nowhere near the start is just a character in a name,
        // and a name with no `~` is not about the home directory at all.
        assert_eq!(super::expand("sounds/~/coin.wav", Some(home)), None);
        assert_eq!(super::expand("coin.wav", Some(home)), None);
        assert_eq!(super::expand("~/coin.wav", None), None);
    }

    #[test]
    fn the_sound_directories_never_include_the_working_directory() {
        for directory in sound_directories() {
            assert!(directory.is_absolute(), "{}", directory.display());
        }
    }

    #[test]
    fn a_burst_of_notifications_is_one_sound() {
        let start = Instant::now();
        let interval = Duration::from_millis(2_000);

        assert!(due(None, start, interval));
        assert!(!due(
            Some(start),
            start + Duration::from_millis(500),
            interval
        ));
        assert!(!due(
            Some(start),
            start + Duration::from_millis(1_999),
            interval
        ));
        assert!(due(
            Some(start),
            start + Duration::from_millis(2_000),
            interval
        ));
    }

    #[test]
    fn no_interval_means_every_notification_sounds() {
        let start = Instant::now();

        assert!(due(Some(start), start, Duration::ZERO));
    }
}
