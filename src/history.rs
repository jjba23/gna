// gna -- a notification daemon for the desktop
//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! History that outlives the daemon.
//!
//! A notification centre that forgets everything when the session restarts is
//! a corner with a nicer window around it.  Gná therefore writes its store to
//! `$XDG_STATE_HOME/gna/history.ini` and reads it back before the first toast
//! can arrive.  The file is deliberately not a database: one versioned header,
//! one record per notification, `key value` lines, and percent escapes for the
//! bytes a line cannot carry (newlines, tabs, `%`).  That keeps it readable,
//! diffable, and writable without another dependency.
//!
//! Inline `image-data` is not persisted.  Pixels are the one part of a
//! notification that is large, cheap to fetch again, and awkward to justify
//! storing in a text file; the icon and image *names* are kept, so a restored
//! card still paints something sensible.
//!
//! Writes are atomic: the new history is written beside the old one and then
//! renamed over it, so a crash in the middle leaves the previous history
//! intact instead of a half-written file the next start cannot read.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::notifications::{Action, Notification};

/// The first line of every history file.  The number is the format version: a
/// future format can refuse this one instead of misreading it.
pub const HEADER: &str = "gna-history 1";

/// A ceiling on how many records a file may claim, so a corrupt or hostile file
/// cannot make the daemon allocate without bound before the store's own limit
/// applies.
const MAX_RECORDS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub notifications: Vec<Notification>,
    pub next_id: u32,
}

/// The history one store produces, as the bytes of a file.
pub fn encode(notifications: &[Notification], next_id: u32) -> String {
    let mut output = String::with_capacity(64 + notifications.len() * 128);

    output.push_str(HEADER);
    output.push('\n');
    output.push_str("next-id ");
    output.push_str(&next_id.to_string());
    output.push('\n');

    for notification in notifications {
        output.push_str("---\n");
        field(&mut output, "id", &notification.id.to_string());
        field(&mut output, "app-name", &notification.app_name);
        field(&mut output, "app-icon", &notification.app_icon);
        field(&mut output, "summary", &notification.summary);
        field(&mut output, "body", &notification.body);
        field(&mut output, "urgency", &notification.urgency.to_string());
        field(
            &mut output,
            "transient",
            &notification.transient.to_string(),
        );
        field(&mut output, "resident", &notification.resident.to_string());
        field(&mut output, "read", &notification.read.to_string());
        field(
            &mut output,
            "timestamp",
            &notification.timestamp_us.to_string(),
        );
        field(
            &mut output,
            "expire-timeout",
            &notification.expire_timeout.to_string(),
        );

        if let Some(progress) = notification.progress {
            field(&mut output, "progress", &progress.to_string());
        }

        if let Some(stack_tag) = &notification.stack_tag {
            field(&mut output, "stack-tag", stack_tag);
        }

        if let Some(sound) = &notification.sound {
            field(&mut output, "sound", &sound.to_string_lossy());
        }

        field(&mut output, "repeats", &notification.repeats.to_string());

        if let Some(desktop_entry) = &notification.desktop_entry {
            field(&mut output, "desktop-entry", desktop_entry);
        }

        if let Some(image_path) = &notification.image_path {
            field(&mut output, "image-path", image_path);
        }

        if let Some(category) = &notification.category {
            field(&mut output, "category", category);
        }

        for action in &notification.actions {
            output.push_str("action ");
            output.push_str(&escape(&action.id));
            output.push('\t');
            output.push_str(&escape(&action.label));
            output.push('\n');
        }
    }

    output
}

/// Parse a history file.  A file with the wrong header is an error; a file with
/// the right header keeps every record it can read and ignores the rest.  A
/// single damaged record must not cost the user the other 199.
pub fn parse(text: &str) -> Result<History, String> {
    let mut lines = text.lines();
    let header = lines.next().unwrap_or("").trim_end_matches('\r');

    if header != HEADER {
        return Err(format!("expected '{HEADER}' as the first line"));
    }

    let mut next_id = 0u32;
    let mut records: Vec<Notification> = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut current: Option<Notification> = None;
    let mut actions: Vec<Action> = Vec::new();

    for line in lines {
        let line = line.trim_end_matches('\r');

        if line.is_empty() {
            continue;
        }

        if line == "---" {
            if let Some(notification) = current.take() {
                finish(&mut records, &mut seen, notification, &mut actions);
            }

            current = Some(template());

            continue;
        }

        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };

        let Some(notification) = current.as_mut() else {
            if key == "next-id" {
                next_id = value.trim().parse().unwrap_or(0);
            }

            continue;
        };

        match key {
            "id" => notification.id = value.parse().unwrap_or(0),
            "app-name" => notification.app_name = unescape(value),
            "app-icon" => notification.app_icon = unescape(value),
            "summary" => notification.summary = unescape(value),
            "body" => notification.body = unescape(value),
            "desktop-entry" => notification.desktop_entry = Some(unescape(value)),
            "image-path" => notification.image_path = Some(unescape(value)),
            "category" => notification.category = Some(unescape(value)),
            "urgency" => notification.urgency = value.parse().unwrap_or(1),
            "transient" => notification.transient = value == "true",
            "resident" => notification.resident = value == "true",
            "read" => notification.read = value == "true",
            "timestamp" => notification.timestamp_us = value.parse().unwrap_or(0),
            "expire-timeout" => notification.expire_timeout = value.parse().unwrap_or(-1),
            "progress" => {
                notification.progress = value.parse().ok().map(|progress: u8| progress.min(100));
            }
            "stack-tag" => notification.stack_tag = Some(unescape(value)),
            "sound" => notification.sound = Some(PathBuf::from(unescape(value))),
            "repeats" => notification.repeats = value.parse().unwrap_or(1).max(1),
            "action" => {
                let (id, label) = value.split_once('\t').unwrap_or((value, ""));

                if !id.is_empty() {
                    actions.push(Action {
                        id: unescape(id),
                        label: unescape(label),
                    });
                }
            }
            // A key a newer daemon wrote is not this build's business.
            _ => {}
        }
    }

    if let Some(notification) = current.take() {
        finish(&mut records, &mut seen, notification, &mut actions);
    }

    let highest = records
        .iter()
        .map(|notification| notification.id)
        .max()
        .unwrap_or(0);

    Ok(History {
        notifications: records,
        next_id: next_id.max(highest),
    })
}

/// Read the history at `path`.  A missing file is `None`, not an error: the
/// first run has no history to read.
pub fn load(path: &Path) -> Result<Option<History>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text)
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

/// Write the history atomically, creating its directory when this is the first
/// save.  The temporary file keeps the final suffix, so an editor or a tool
/// watching the state directory sees a rename rather than a truncated file.
pub fn save(path: &Path, notifications: &[Notification], next_id: u32) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;

        // Notification bodies can be private.  The history lives in a
        // directory only its owner can enter, and the file inherits that.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }

    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");

    let temporary = PathBuf::from(temporary);

    std::fs::write(&temporary, encode(notifications, next_id))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))?;
    }

    std::fs::rename(&temporary, path)?;

    Ok(())
}

fn template() -> Notification {
    Notification {
        id: 0,
        app_name: String::new(),
        app_icon: String::new(),
        summary: String::new(),
        body: String::new(),
        desktop_entry: None,
        image_path: None,
        image_data: None,
        category: None,
        urgency: 1,
        transient: false,
        resident: false,
        read: false,
        timestamp_us: 0,
        expire_timeout: -1,
        progress: None,
        stack_tag: None,
        sound: None,
        repeats: 1,
        actions: Vec::new(),
    }
}

fn finish(
    records: &mut Vec<Notification>,
    seen: &mut HashSet<u32>,
    mut notification: Notification,
    actions: &mut Vec<Action>,
) {
    notification.actions = std::mem::take(actions);

    if notification.id == 0 || records.len() >= MAX_RECORDS {
        return;
    }

    if seen.insert(notification.id) {
        records.push(notification);
    }
}

fn field(output: &mut String, key: &str, value: &str) {
    output.push_str(key);
    output.push(' ');
    output.push_str(&escape(value));
    output.push('\n');
}

/// Percent-escape the characters a line cannot carry.  Ordinary text — in any
/// language — is written as it is, so the file stays readable; only the
/// separator and control characters become escapes.
fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());

    for character in value.chars() {
        match character {
            '%' => escaped.push_str("%25"),
            '\n' => escaped.push_str("%0A"),
            '\r' => escaped.push_str("%0D"),
            '\t' => escaped.push_str("%09"),
            control if control.is_control() => {
                let mut buffer = [0u8; 4];

                for byte in control.encode_utf8(&mut buffer).bytes() {
                    push_escape(&mut escaped, byte);
                }
            }
            character => escaped.push(character),
        }
    }

    escaped
}

fn push_escape(output: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    output.push('%');
    output.push(HEX[(byte >> 4) as usize] as char);
    output.push(HEX[(byte & 0x0f) as usize] as char);
}

/// The inverse of [`escape`].  A malformed escape is kept literally rather than
/// discarding the rest of the value.
fn unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            decoded.push(high << 4 | low);
            index += 3;

            continue;
        }

        decoded.push(bytes[index]);
        index += 1;
    }

    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(id: u32) -> Notification {
        Notification {
            id,
            app_name: "Mail".to_owned(),
            app_icon: "mail-unread".to_owned(),
            summary: "One new message".to_owned(),
            body: "From a friend".to_owned(),
            desktop_entry: Some("org.example.Mail".to_owned()),
            image_path: Some("/tmp/avatar.png".to_owned()),
            image_data: None,
            category: Some("email".to_owned()),
            urgency: 1,
            transient: false,
            resident: false,
            read: false,
            timestamp_us: 1_700_000_000_000_000,
            expire_timeout: 4_000,
            progress: None,
            stack_tag: None,
            sound: None,
            repeats: 1,
            actions: vec![Action {
                id: "default".to_owned(),
                label: "Open".to_owned(),
            }],
        }
    }

    #[test]
    fn a_history_survives_the_round_trip() {
        let mut first = notice(1);

        first.app_name = "Météo".to_owned();
        first.summary = "Rain\nand 100% chance of tabs\ttoo".to_owned();
        first.body = "Line one\nLine two — with an em dash and % signs".to_owned();
        first.actions = vec![
            Action {
                id: "default".to_owned(),
                label: "Open\nweather".to_owned(),
            },
            Action {
                id: "dismiss".to_owned(),
                label: "Later".to_owned(),
            },
        ];
        first.transient = true;
        first.read = true;

        let history = History {
            notifications: vec![first.clone(), notice(2)],
            next_id: 7,
        };
        let encoded = encode(&history.notifications, history.next_id);
        let parsed = parse(&encoded).expect("our own history parses");

        assert_eq!(parsed, history);
        assert_eq!(
            parsed.notifications[0].actions[0].label, "Open\nweather",
            "newlines in an action label are escaped, not lost"
        );
        assert!(parsed.notifications[0].read);
        assert!(parsed.notifications[1].actions.len() == 1);
    }

    #[test]
    fn a_record_without_an_end_marker_is_still_read() {
        let encoded =
            format!("{HEADER}\nnext-id 4\n---\nid 3\napp-name Clock\nsummary Tick\ntimestamp 5\n");
        let parsed = parse(&encoded).expect("a truncated tail is not fatal");

        assert_eq!(parsed.notifications.len(), 1);
        assert_eq!(parsed.notifications[0].app_name, "Clock");
        assert_eq!(parsed.next_id, 4);
    }

    #[test]
    fn a_foreign_file_is_refused() {
        assert!(parse("").is_err());
        assert!(parse("notify-send log\n").is_err());
        assert!(parse("gna-history 2\n").is_err());
    }

    #[test]
    fn damaged_or_unknown_records_are_skipped() {
        let encoded = format!(
            "{HEADER}\nnext-id 1\n---\nid 0\nsummary No id\n---\nid 2\nsummary First\nfuture-key 1\n---\nid 2\nsummary Duplicate\n---\nid 3\nsummary Third\n"
        );
        let parsed = parse(&encoded).expect("the readable records survive");

        assert_eq!(parsed.notifications.len(), 2);
        assert_eq!(parsed.notifications[0].summary, "First");
        assert_eq!(parsed.notifications[1].summary, "Third");
        assert_eq!(parsed.next_id, 3, "the next id moves past every record");
    }

    #[test]
    fn a_saved_history_is_read_back_and_a_missing_one_is_not_an_error() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("state/gna/history.ini");

        assert_eq!(load(&path).expect("missing is fine"), None);

        save(&path, &[notice(4)], 9).expect("the save creates its directory");

        let loaded = load(&path).expect("the history loads").expect("it exists");

        assert_eq!(loaded.next_id, 9);
        assert_eq!(loaded.notifications, [notice(4)]);
    }

    #[cfg(unix)]
    #[test]
    fn the_saved_history_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("a temporary directory");
        let path = directory.path().join("state/gna/history.ini");

        save(&path, &[notice(4)], 9).expect("the save creates its directory");

        let file = std::fs::metadata(&path).expect("the file exists");
        let folder =
            std::fs::metadata(path.parent().expect("a parent")).expect("the folder exists");

        assert_eq!(file.permissions().mode() & 0o777, 0o600);
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn escaping_keeps_every_byte_that_a_line_cannot_hold() {
        let text = "a%b\nc\td\re\u{7f}✓";

        assert_eq!(unescape(&escape(text)), text);
        assert_eq!(unescape("100% sure"), "100% sure");
        assert_eq!(unescape("%zz"), "%zz");
    }
}
