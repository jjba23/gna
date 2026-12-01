//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The rules a settings file writes.
//!
//! A rule has two halves: what it applies to, and what it decides.  The first
//! half is a set of criteria a notification must all meet (they are ANDed, as
//! in dunst and mako); the second is what changes when it does.  A rule with no
//! criteria matches every notification, which is how a file sets a daemon-wide
//! default with one rule.
//!
//! Text is matched with shell-style globs, `*` and `?`, and compared without
//! case.  Gná keeps no regular-expression engine in its dependency list, and a
//! case-blind match on an application name is what people mean when they write
//! `#:app-name "firefox"`; the manual says so where it documents the language.

use crate::notifications::NotificationRequest;

/// One shell-style pattern: `*` is any run of characters, `?` is exactly one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    source: String,
    characters: Vec<char>,
}

impl Pattern {
    pub fn new(source: &str) -> Self {
        Self {
            source: source.to_owned(),
            characters: lowered(source),
        }
    }

    /// The pattern as the settings file wrote it, for `--print-config`.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether `text` is described by this pattern.  An empty pattern matches
    /// only an empty text, and a pattern without a wildcard is an exact match.
    pub fn matches(&self, text: &str) -> bool {
        let text = lowered(text);
        let mut pattern = 0;
        let mut at = 0;
        let mut star: Option<usize> = None;
        let mut resume = 0;

        while at < text.len() {
            if pattern < self.characters.len()
                && (self.characters[pattern] == '?' || self.characters[pattern] == text[at])
            {
                pattern += 1;
                at += 1;
            } else if pattern < self.characters.len() && self.characters[pattern] == '*' {
                star = Some(pattern);
                resume = at;
                pattern += 1;
            } else if let Some(branch) = star {
                pattern = branch + 1;
                resume += 1;
                at = resume;
            } else {
                return false;
            }
        }

        while self.characters.get(pattern) == Some(&'*') {
            pattern += 1;
        }

        pattern == self.characters.len()
    }
}

fn lowered(text: &str) -> Vec<char> {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// What one rule looks for and what it decides.
///
/// `match_` fields are criteria; the others are decisions.  A boolean criterion
/// is only ever "must be true": `#f` already means "unset" in this settings
/// language, so there is no way to write "must be false" — which is why the
/// filter is spelled `#:match-transient?` and not `#:transient?`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rule {
    pub app_name: Option<Pattern>,
    pub desktop_entry: Option<Pattern>,
    pub summary: Option<Pattern>,
    pub body: Option<Pattern>,
    pub category: Option<Pattern>,
    pub match_urgency: Option<u8>,
    pub match_transient: Option<bool>,
    pub match_actionable: Option<bool>,
    pub ignore: bool,
    pub timeout: Option<i32>,
    pub set_urgency: Option<u8>,
    pub set_transient: Option<bool>,
    pub sticky: bool,
    /// A sound for the notifications this rule matches, as the file wrote it;
    /// the settings reader resolves it to a path before the daemon uses it.
    pub sound: Option<String>,
    /// Silence this rule's notifications, whatever the settings' own sound is.
    pub mute: bool,
}

impl Rule {
    /// Whether every criterion this rule carries is met.  A rule with none
    /// matches everything.
    pub fn matches(&self, request: &NotificationRequest) -> bool {
        let text = |pattern: &Option<Pattern>, value: &str| {
            pattern
                .as_ref()
                .is_none_or(|pattern| pattern.matches(value))
        };

        text(&self.app_name, &request.app_name)
            && text(
                &self.desktop_entry,
                request.desktop_entry.as_deref().unwrap_or(""),
            )
            && text(&self.summary, &request.summary)
            && text(&self.body, &request.body)
            && text(&self.category, request.category.as_deref().unwrap_or(""))
            && self
                .match_urgency
                .is_none_or(|urgency| request.urgency == urgency)
            && self
                .match_transient
                .is_none_or(|transient| request.transient == transient)
            && self
                .match_actionable
                .is_none_or(|actionable| !request.actions.is_empty() == actionable)
    }

    /// What this rule says, as one line of `--print-config`.
    pub fn describe(&self) -> String {
        let mut criteria: Vec<String> = Vec::new();

        let mut add = |name: &str, source: String| criteria.push(format!("{name}={source}"));

        if let Some(pattern) = &self.app_name {
            add("app-name", format!("\"{}\"", pattern.source()));
        }

        if let Some(pattern) = &self.desktop_entry {
            add("desktop-entry", format!("\"{}\"", pattern.source()));
        }

        if let Some(pattern) = &self.summary {
            add("summary", format!("\"{}\"", pattern.source()));
        }

        if let Some(pattern) = &self.body {
            add("body", format!("\"{}\"", pattern.source()));
        }

        if let Some(pattern) = &self.category {
            add("category", format!("\"{}\"", pattern.source()));
        }

        if let Some(urgency) = self.match_urgency {
            add("match-urgency", urgency_name(urgency).to_owned());
        }

        if self.match_transient == Some(true) {
            add("match-transient", "true".to_owned());
        }

        if self.match_actionable == Some(true) {
            add("match-actionable", "true".to_owned());
        }

        let mut decisions: Vec<String> = Vec::new();

        if self.ignore {
            decisions.push("ignore".to_owned());
        }

        if self.sticky {
            decisions.push("sticky".to_owned());
        }

        if let Some(timeout) = self.timeout {
            decisions.push(format!("timeout {timeout}"));
        }

        if let Some(urgency) = self.set_urgency {
            decisions.push(format!("urgency {}", urgency_name(urgency)));
        }

        if let Some(transient) = self.set_transient {
            decisions.push(format!("transient {transient}"));
        }

        if self.mute {
            decisions.push("mute".to_owned());
        }

        if let Some(sound) = &self.sound {
            decisions.push(format!("sound {sound}"));
        }

        format!(
            "{} => {}",
            if criteria.is_empty() {
                "any".to_owned()
            } else {
                criteria.join(" ")
            },
            if decisions.is_empty() {
                "nothing".to_owned()
            } else {
                decisions.join(", ")
            }
        )
    }
}

/// The name the protocol gives an urgency, for a line a person reads.
pub fn urgency_name(urgency: u8) -> &'static str {
    match urgency {
        0 => "low",
        2 => "critical",
        _ => "normal",
    }
}

/// The urgency a settings value names: a symbol or string (`low`, `normal`,
/// `critical`) or a number, clamped to the protocol's three levels.
pub fn urgency(text: &str) -> Option<u8> {
    match text.to_lowercase().as_str() {
        "low" => Some(0),
        "normal" => Some(1),
        "critical" => Some(2),
        _ => None,
    }
}

pub fn urgency_from_number(number: i64) -> u8 {
    number.clamp(0, 2) as u8
}

/// Apply every matching rule to `request`, in the order the file wrote them, so
/// a later rule sees what an earlier one decided.  Answer whether the
/// notification is to be dropped.
pub fn apply(rules: &[Rule], request: &mut NotificationRequest) -> bool {
    let mut ignored = false;

    for rule in rules {
        if !rule.matches(request) {
            continue;
        }

        if let Some(urgency) = rule.set_urgency {
            request.urgency = urgency;
        }

        if let Some(transient) = rule.set_transient {
            request.transient = transient;
        }

        if rule.mute {
            request.mute = true;
            request.sound = None;
        } else if let Some(sound) = &rule.sound {
            request.sound = Some(sound.clone());
        }

        // Zero is Gná's "until it is dismissed", which is what a sticky rule
        // means: `#:sticky?` beats a timeout on an earlier rule.
        if rule.sticky {
            request.expire_timeout = 0;
        } else if let Some(timeout) = rule.timeout {
            request.expire_timeout = timeout.max(0);
        }

        ignored |= rule.ignore;
    }

    ignored
}

#[cfg(test)]
mod tests {
    use super::{Pattern, Rule, apply, urgency, urgency_from_number, urgency_name};
    use crate::notifications::{Action, NotificationRequest};

    fn request(app: &str, summary: &str) -> NotificationRequest {
        NotificationRequest {
            app_name: app.to_owned(),
            summary: summary.to_owned(),
            ..NotificationRequest::default()
        }
    }

    #[test]
    fn a_glob_matches_what_it_says() {
        for (pattern, text, expected) in [
            ("firefox", "firefox", true),
            ("firefox", "Firefox", true),
            ("FIREFOX", "firefox", true),
            ("*fox", "firefox", true),
            ("fire*", "firefox", true),
            ("f?refox", "firefox", true),
            ("f?refox", "firefoxx", false),
            ("*", "", true),
            ("", "", true),
            ("", "x", false),
            ("*a*b*", "xaybz", true),
            ("*a*b*", "xaybz c", true),
            ("*build*", "the build failed", true),
            ("*build*", "the deploy failed", false),
            ("notify-send", "notify-send", true),
            ("notify-send", "notify", false),
        ] {
            assert_eq!(
                Pattern::new(pattern).matches(text),
                expected,
                "{pattern} against {text}"
            );
        }
    }

    #[test]
    fn a_pattern_keeps_what_the_file_wrote() {
        assert_eq!(Pattern::new("Fire*fox").source(), "Fire*fox");
    }

    #[test]
    fn criteria_are_anded_and_an_empty_rule_matches_everything() {
        let rule = Rule::default();
        assert!(rule.matches(&request("anything", "at all")));

        let rule = Rule {
            app_name: Some(Pattern::new("mail*")),
            summary: Some(Pattern::new("*shipped*")),
            ..Rule::default()
        };

        assert!(rule.matches(&request("Mail", "Your order has shipped")));
        assert!(!rule.matches(&request("Mail", "Your order is late")));
        assert!(!rule.matches(&request("Build", "Your order has shipped")));
    }

    #[test]
    fn urgency_and_flags_are_criteria_too() {
        let rule = Rule {
            match_urgency: Some(2),
            ..Rule::default()
        };
        let mut critical = request("Build", "failed");

        critical.urgency = 2;
        assert!(rule.matches(&critical));

        critical.urgency = 1;
        assert!(!rule.matches(&critical));

        let rule = Rule {
            match_transient: Some(true),
            ..Rule::default()
        };
        assert!(!rule.matches(&request("Build", "failed")));

        let rule = Rule {
            match_actionable: Some(true),
            ..Rule::default()
        };
        let mut actionable = request("Build", "failed");

        assert!(!rule.matches(&actionable));

        actionable.actions.push(Action {
            id: "default".to_owned(),
            label: "Open".to_owned(),
        });
        assert!(rule.matches(&actionable));
    }

    #[test]
    fn later_rules_see_what_earlier_ones_decided() {
        let rules = vec![
            Rule {
                app_name: Some(Pattern::new("build")),
                set_urgency: Some(2),
                ..Rule::default()
            },
            // Only a critical notification gets the sticky timeout, and only
            // because the rule before it made this one critical.
            Rule {
                match_urgency: Some(2),
                sticky: true,
                ..Rule::default()
            },
        ];
        let mut build = request("Build", "failed");
        let mut mail = request("Mail", "hello");

        assert!(!apply(&rules, &mut build));
        assert!(!apply(&rules, &mut mail));

        assert_eq!(build.urgency, 2);
        assert_eq!(build.expire_timeout, 0);
        assert_eq!(mail.urgency, 1);
        assert_eq!(mail.expire_timeout, -1);
    }

    #[test]
    fn a_timeout_and_a_sticky_rule_replace_the_client_choice() {
        let mut notification = request("app", "text");

        notification.expire_timeout = 3_000;
        assert!(!apply(
            &[Rule {
                timeout: Some(500),
                ..Rule::default()
            }],
            &mut notification
        ));
        assert_eq!(notification.expire_timeout, 500);

        assert!(!apply(
            &[Rule {
                sticky: true,
                timeout: Some(500),
                ..Rule::default()
            }],
            &mut notification
        ));
        assert_eq!(notification.expire_timeout, 0);
    }

    #[test]
    fn an_ignoring_rule_drops_the_notification_and_the_others_still_run() {
        let rules = vec![
            Rule {
                app_name: Some(Pattern::new("spam*")),
                ignore: true,
                ..Rule::default()
            },
            Rule {
                ignore: false,
                set_transient: Some(true),
                ..Rule::default()
            },
        ];
        let mut spam = request("Spammer", "buy");

        assert!(apply(&rules, &mut spam));
        assert!(spam.transient);
    }

    #[test]
    fn a_rule_can_choose_a_sound_or_silence_one() {
        let mut notification = request("Mail", "new message");
        let rules = vec![
            Rule {
                app_name: Some(Pattern::new("mail")),
                sound: Some("/sounds/mail.wav".to_owned()),
                ..Rule::default()
            },
            Rule {
                app_name: Some(Pattern::new("chat*")),
                mute: true,
                ..Rule::default()
            },
        ];

        assert!(!apply(&rules, &mut notification));
        assert_eq!(notification.sound.as_deref(), Some("/sounds/mail.wav"));

        let mut chat = request("Chatter", "hello");
        // The mail rule does not match, the mute rule does.
        assert!(!apply(&rules, &mut chat));
        assert!(chat.mute);
        assert!(chat.sound.is_none());

        let described = Rule {
            mute: true,
            ..Rule::default()
        };

        assert_eq!(described.describe(), "any => mute");
    }

    #[test]
    fn a_rule_describes_itself_for_print_config() {
        let rule = Rule {
            app_name: Some(Pattern::new("Build")),
            summary: Some(Pattern::new("*fail*")),
            ignore: true,
            ..Rule::default()
        };

        assert_eq!(
            rule.describe(),
            "app-name=\"Build\" summary=\"*fail*\" => ignore"
        );
        assert_eq!(Rule::default().describe(), "any => nothing");
    }

    #[test]
    fn an_urgency_reads_from_a_name_or_a_number() {
        assert_eq!(urgency("LOW"), Some(0));
        assert_eq!(urgency("normal"), Some(1));
        assert_eq!(urgency("critical"), Some(2));
        assert_eq!(urgency("urgent"), None);
        assert_eq!(urgency_from_number(-4), 0);
        assert_eq!(urgency_from_number(2), 2);
        assert_eq!(urgency_from_number(9), 2);
        assert_eq!(urgency_name(0), "low");
        assert_eq!(urgency_name(1), "normal");
        assert_eq!(urgency_name(2), "critical");
    }
}
