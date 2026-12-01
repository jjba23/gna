//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The control interface: what a daemon that is already running can be told.
//!
//! Dunst answers `dunstctl` and mako answers `makoctl`; this is the same idea on
//! Gná's own name.  The interface is exported next to
//! `org.freedesktop.Notifications`, so a script can drive the daemon with one
//! `gdbus call`, and `gna --count`, `--list`, `--dnd` and friends are thin
//! clients of it: the command line does not need a second daemon to ask.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::notifications::{Notification, NotificationService};

/// Where the control object lives.  It is not on the notification object path:
/// a client that only knows the protocol must not find extra methods there.
pub const PATH: &str = "/org/jointhefreeworld/gna/Control";
pub const INTERFACE: &str = "org.jointhefreeworld.gna.Control";

/// The actions `ToggleCentre` and `Reload` ask the application to run.  They
/// live in `main` beside the widgets and the settings they belong to.
pub const TOGGLE_ACTION: &str = "toggle-centre";
pub const RELOAD_ACTION: &str = "reload";

const XML: &str = "<node>
  <interface name='org.jointhefreeworld.gna.Control'>
    <method name='Dismiss'>
      <arg type='u' name='id' direction='in'/>
      <arg type='b' name='dismissed' direction='out'/>
    </method>
    <method name='DismissAll'>
      <arg type='u' name='closed' direction='out'/>
    </method>
    <method name='SetDnd'>
      <arg type='b' name='enabled' direction='in'/>
      <arg type='b' name='dnd' direction='out'/>
    </method>
    <method name='GetDnd'>
      <arg type='b' name='dnd' direction='out'/>
    </method>
    <method name='Count'>
      <arg type='u' name='total' direction='out'/>
      <arg type='u' name='unread' direction='out'/>
    </method>
    <method name='GetNotifications'>
      <arg type='s' name='json' direction='out'/>
    </method>
    <method name='RestoreLast'>
      <arg type='u' name='id' direction='out'/>
    </method>
    <method name='ShowHud'>
      <arg type='s' name='kind' direction='in'/>
      <arg type='i' name='value' direction='in'/>
      <arg type='s' name='detail' direction='in'/>
      <arg type='b' name='muted' direction='in'/>
      <arg type='b' name='shown' direction='out'/>
    </method>
    <method name='ToggleCentre'/>
    <method name='Reload'/>
  </interface>
</node>";

/// Export the control interface on `connection`.  A node that does not parse is
/// reported and the daemon keeps working without it: control is a convenience,
/// not a reason to refuse notifications.
pub fn export(
    service: &NotificationService,
    connection: &gio::DBusConnection,
) -> Option<gio::RegistrationId> {
    let info = match gio::DBusNodeInfo::for_xml(XML) {
        Ok(info) => info,
        Err(error) => {
            eprintln!("gna: the control interface did not parse: {error}");

            return None;
        }
    };
    let interface = info.lookup_interface(INTERFACE)?;
    let service = service.clone();
    let registration = connection
        .register_object(PATH, &interface)
        .method_call(
            move |_connection,
                  _sender,
                  _object_path,
                  _interface_name,
                  method_name,
                  parameters,
                  invocation| {
                handle(&service, method_name, &parameters, invocation);
            },
        )
        .build();

    match registration {
        Ok(registration) => Some(registration),
        Err(error) => {
            eprintln!("gna: could not export the control interface: {error}");

            None
        }
    }
}

fn handle(
    service: &NotificationService,
    method: &str,
    parameters: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "Dismiss" => {
            let Some((id,)) = parameters.get::<(u32,)>() else {
                invocation.return_error(gio::DBusError::InvalidArgs, "Dismiss needs a u");

                return;
            };

            invocation.return_value(Some(&(service.close(id),).to_variant()));
        }
        "DismissAll" => {
            let closed = service.count() as u32;

            service.close_all();
            invocation.return_value(Some(&(closed,).to_variant()));
        }
        "SetDnd" => {
            let Some((enabled,)) = parameters.get::<(bool,)>() else {
                invocation.return_error(gio::DBusError::InvalidArgs, "SetDnd needs a b");

                return;
            };

            service.set_dnd(enabled);
            invocation.return_value(Some(&(service.has_dnd(),).to_variant()));
        }
        "GetDnd" => {
            invocation.return_value(Some(&(service.has_dnd(),).to_variant()));
        }
        "Count" => {
            let value = (service.count() as u32, service.unread_count() as u32).to_variant();

            invocation.return_value(Some(&value));
        }
        "GetNotifications" => {
            let body = json(&service.snapshot());

            invocation.return_value(Some(&(body,).to_variant()));
        }
        "RestoreLast" => {
            invocation.return_value(Some(&(service.restore_last(),).to_variant()));
        }
        // The HUD is not a notification and is not stored: a brightness key
        // asks for a card, not for something to read later.  The answer says
        // whether one was drawn, so a script can tell a session with `#:no-hud? #t`
        // from one that showed it.
        "ShowHud" => {
            let Some((kind, value, detail, muted)) =
                parameters.get::<(String, i32, String, bool)>()
            else {
                invocation.return_error(gio::DBusError::InvalidArgs, "ShowHud needs (s i s b)");

                return;
            };
            let hud = hud_for(service, &kind, value, &detail, muted);
            let shown = crate::hud::show(hud);

            invocation.return_value(Some(&(shown,).to_variant()));
        }
        "ToggleCentre" => {
            activate(TOGGLE_ACTION);
            invocation.return_value(None);
        }
        "Reload" => {
            activate(RELOAD_ACTION);
            invocation.return_value(None);
        }
        _ => {
            invocation.return_error(
                gio::DBusError::UnknownMethod,
                &format!("gna does not implement {method}"),
            );
        }
    }
}

/// The HUD a `ShowHud` call asks for.  A caller that asks for the
/// do-not-disturb card without saying which state the session is in means the
/// daemon's own: the useful answer is the state that is actually in force.
fn hud_for(
    service: &NotificationService,
    kind: &str,
    value: i32,
    detail: &str,
    muted: bool,
) -> crate::hud::Hud {
    let hud = crate::hud::from_parts(kind, value, detail, muted);

    if hud.kind != crate::hud::HudKind::DoNotDisturb {
        return hud;
    }

    match hud.detail.as_deref() {
        // Nothing said: the state the session is in is the useful answer.
        None => crate::hud::for_do_not_disturb(service.has_dnd()),
        // The caller named the state, and "On" is the engaged card.
        Some("On") => hud.mute(),
        Some(_) => hud,
    }
}

fn activate(action: &str) {
    let Some(application) = gio::Application::default() else {
        return;
    };

    application.activate_action(action, None);
}

/// One out argument, whichever shape GDBus used for it.
///
/// A method with one return value is answered with a one-element tuple on the
/// wire, while a method with several is answered with a tuple of them; this
/// reads the first shape either way, so a CLI flag does not have to know which
/// one a given method has.
pub fn one<T>(value: &glib::Variant) -> Option<T>
where
    T: glib::variant::FromVariant,
{
    value
        .get::<T>()
        .or_else(|| value.get::<(T,)>().map(|(first,)| first))
}

/// Call one control method on the running daemon.  The call is synchronous and
/// never starts a service: a control command that starts a notification daemon
/// is a control command that changed the session instead of reading it.
pub fn call(method: &str, parameters: Option<&glib::Variant>) -> Result<glib::Variant, String> {
    let connection = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
        .map_err(|error| format!("cannot reach the session bus: {error}"))?;

    connection
        .call_sync(
            Some(crate::notifications::BUS_NAME),
            PATH,
            INTERFACE,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            5_000,
            None::<&gio::Cancellable>,
        )
        .map_err(explain)
}

/// One sentence for a failed call: the two failures a user actually meets are
/// "nothing is running" and "the session's daemon is not Gná".
fn explain(error: glib::Error) -> String {
    if let Some(kind) = error.kind::<gio::DBusError>() {
        match kind {
            gio::DBusError::ServiceUnknown | gio::DBusError::NameHasNoOwner => {
                return "no running gná on this session bus".to_owned();
            }
            gio::DBusError::UnknownMethod
            | gio::DBusError::UnknownInterface
            | gio::DBusError::UnknownObject => {
                return "the session's notification daemon is not gná".to_owned();
            }
            _ => {}
        }
    }

    error.message().to_owned()
}

/// The store as one JSON array, which is what `--list` prints and what
/// `makoctl list -j` gives a script.  Written by hand because Gná carries no
/// JSON dependency for one page of output.
pub fn json(notifications: &[Notification]) -> String {
    let mut output = String::from("[");

    for (index, notification) in notifications.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }

        output.push('{');
        push_number(&mut output, "id", u64::from(notification.id));
        output.push(',');
        push_text(&mut output, "app_name", &notification.app_name);
        output.push(',');
        push_text(&mut output, "app_icon", &notification.app_icon);
        output.push(',');
        push_text(&mut output, "summary", &notification.summary);
        output.push(',');
        push_text(&mut output, "body", &notification.body);
        output.push(',');
        push_optional(
            &mut output,
            "desktop_entry",
            notification.desktop_entry.as_deref(),
        );
        output.push(',');
        push_optional(&mut output, "category", notification.category.as_deref());
        output.push(',');
        push_number(&mut output, "urgency", u64::from(notification.urgency));
        output.push(',');
        push_flag(&mut output, "transient", notification.transient);
        output.push(',');
        push_flag(&mut output, "resident", notification.resident);
        output.push(',');
        push_flag(&mut output, "read", notification.read);
        output.push(',');
        push_number(&mut output, "timestamp", notification.timestamp_us as u64);
        output.push(',');
        push_number(
            &mut output,
            "expire_timeout",
            notification.expire_timeout.max(0) as u64,
        );
        output.push(',');

        match notification.progress {
            Some(progress) => push_number(&mut output, "progress", u64::from(progress)),
            None => {
                output.push_str("\"progress\":null");
            }
        }

        output.push(',');
        push_optional(&mut output, "stack_tag", notification.stack_tag.as_deref());
        output.push(',');
        push_optional(
            &mut output,
            "sound",
            notification.sound.as_deref().and_then(|path| path.to_str()),
        );
        output.push(',');
        push_number(&mut output, "repeats", u64::from(notification.repeats));
        output.push_str(",\"actions\":[");

        for (position, action) in notification.actions.iter().enumerate() {
            if position > 0 {
                output.push(',');
            }

            output.push('{');
            push_text(&mut output, "id", &action.id);
            output.push(',');
            push_text(&mut output, "label", &action.label);
            output.push('}');
        }

        output.push_str("]}");
    }

    output.push(']');

    output
}

fn push_number(output: &mut String, key: &str, value: u64) {
    output.push('"');
    escape_into(output, key);
    output.push_str("\":");
    output.push_str(&value.to_string());
}

fn push_text(output: &mut String, key: &str, value: &str) {
    output.push('"');
    escape_into(output, key);
    output.push_str("\":");
    push_string(output, value);
}

fn push_optional(output: &mut String, key: &str, value: Option<&str>) {
    match value {
        Some(value) => push_text(output, key, value),
        None => {
            output.push('"');
            escape_into(output, key);
            output.push_str("\":null");
        }
    }
}

fn push_flag(output: &mut String, key: &str, value: bool) {
    output.push('"');
    escape_into(output, key);
    output.push_str("\":");
    output.push_str(if value { "true" } else { "false" });
}

fn push_string(output: &mut String, value: &str) {
    output.push('"');
    escape_into(output, value);
    output.push('"');
}

/// JSON requires the quote, the backslash and every control character to be
/// escaped; everything else — including any non-Latin text — is written as it
/// is, because the output is UTF-8 by definition.
fn escape_into(output: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                output.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => output.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::json;
    use crate::notifications::{Action, Notification};

    fn notification() -> Notification {
        Notification {
            id: 7,
            app_name: "Mail".to_owned(),
            app_icon: String::new(),
            summary: "A \"quoted\" summary".to_owned(),
            body: "line\nnext".to_owned(),
            desktop_entry: Some("org.example.Mail".to_owned()),
            image_path: None,
            image_data: None,
            category: None,
            urgency: 2,
            transient: false,
            resident: true,
            read: true,
            timestamp_us: 1_700_000_000_000_000,
            expire_timeout: 4_000,
            progress: Some(40),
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
    fn the_store_is_one_json_array() {
        let body = json(&[notification()]);

        assert!(body.starts_with('[') && body.ends_with(']'));
        assert!(body.contains("\"id\":7"));
        assert!(body.contains("\"app_name\":\"Mail\""));
        assert!(body.contains(r#""summary":"A \"quoted\" summary""#));
        assert!(body.contains(r#""body":"line\nnext""#));
        assert!(body.contains("\"resident\":true"));
        assert!(body.contains("\"read\":true"));
        assert!(body.contains("\"progress\":40"));
        assert!(body.contains("\"stack_tag\":null"));
        assert!(body.contains("\"sound\":null"));
        assert!(body.contains("\"repeats\":1"));
        assert!(body.contains(r#""actions":[{"id":"default","label":"Open"}]"#));
    }

    #[test]
    fn an_empty_store_is_an_empty_array() {
        assert_eq!(json(&[]), "[]");
    }

    #[test]
    fn a_control_character_is_escaped_rather_than_written() {
        let mut notice = notification();

        notice.summary = "bell\u{7}".to_owned();

        assert!(json(&[notice]).contains(r#""summary":"bell\u0007""#));
    }
}
