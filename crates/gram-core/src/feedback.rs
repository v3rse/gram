//! Feedback is an explicit submission. Only the two form fields accept free text.
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::{
    logline::{FieldKey, Outcome, Step, parse_line},
    setup::StepState,
};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Bug,
    AppCompatibility,
    Idea,
    Other,
}

pub struct Draft<'a> {
    pub category: Category,
    pub message: &'a str,
    pub contact_email: &'a str,
    pub attach: bool,
}

impl Draft<'_> {
    pub fn email(&self) -> Option<&str> {
        let email = self.contact_email.trim();
        (!email.is_empty()).then_some(email)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.message.contains('\0')
            || self.message.trim().chars().count() < 5
            || self.message.chars().count() > 4000
        {
            return Err("Enter a message of 5 to 4000 characters.");
        }
        // Match the feedback service's ASCII mailbox and domain rules.
        static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i-u)^[a-z0-9_+%-]+(?:\.[a-z0-9_+%-]+)*@[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$").unwrap()
        });
        if let Some(email) = self.email()
            && (email.len() > 254
                || !EMAIL.is_match(email)
                || email
                    .split('@')
                    .next()
                    .is_some_and(|local| local.len() > 64))
        {
            return Err("Enter a valid email address or leave it blank.");
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Diagnostics {
    permissions: &'static str,
    recent_log_lines: Vec<String>,
}

impl Diagnostics {
    pub fn new(accessibility: Option<&StepState>, log: &str) -> Self {
        let permissions = match accessibility {
            Some(StepState::Ready { .. }) => "accessibility_ready",
            Some(StepState::NeedsFix { .. } | StepState::Manual { .. }) => {
                "accessibility_needs_setup"
            }
            Some(StepState::Blocked { .. }) => "accessibility_blocked",
            None => "unknown",
        };
        let mut recent_log_lines: Vec<_> = log.lines().rev().filter_map(redact).take(30).collect();
        recent_log_lines.reverse();
        Self {
            permissions,
            recent_log_lines,
        }
    }
}

fn redact(line: &str) -> Option<String> {
    let mut event = parse_line(line)?;
    // The local grammar permits arbitrary app IDs, toolkit names and labels.
    // Keep only codes we can check against closed lists. Omit text lengths too.
    event.fields.retain(|(key, value)| match key {
        FieldKey::Flow | FieldKey::Reason => true, // Already closed in parse_line.
        FieldKey::Step => Step::ALL.iter().any(|step| step.as_str() == value),
        FieldKey::Result => Outcome::ALL.iter().any(|result| result.as_str() == value),
        _ => false,
    });
    let line = event.to_string();
    (line.len() <= 500).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_unicode_characters_and_checks_optional_email() {
        let valid = |message: &str, contact_email: &str| {
            Draft {
                category: Category::Other,
                message,
                contact_email,
                attach: false,
            }
            .validate()
            .is_ok()
        };
        for message in ["", "    ", " abcd ", "abcd\0e", &"é".repeat(4001)] {
            assert!(!valid(message, ""));
        }
        assert!(valid("ééééé", "  "));
        assert!(valid(&"é".repeat(4000), "test+beta@example.invalid"));
        for email in [
            "a",
            "a@b",
            "a..a@b.co",
            "a@-b.co",
            "a@b.co\nx",
            &format!("{}@b.co", "a".repeat(65)),
        ] {
            assert!(!valid("hello", email));
        }
    }

    #[test]
    fn only_fixed_codes_survive_even_in_well_formed_log_lines() {
        let mut log = String::new();
        for second in 0..35 {
            log.push_str(&format!("2026-01-01T00:00:{second:02}Z INFO trigger flow=fix app=private toolkit=private kind=private result=private step=private count=42 bytes=42\n"));
        }
        log.push_str("private passage\n2026-01-01T00:00:35Z WARN refused reason=private\n");
        let d = Diagnostics::new(
            Some(&StepState::Manual {
                guidance: "private".into(),
            }),
            &log,
        );
        assert_eq!(d.permissions, "accessibility_needs_setup");
        assert_eq!(d.recent_log_lines.len(), 30);
        for (index, line) in d.recent_log_lines.iter().enumerate() {
            assert_eq!(
                line,
                &format!("2026-01-01T00:00:{:02}Z INFO trigger flow=fix", index + 5)
            );
        }
    }
}
