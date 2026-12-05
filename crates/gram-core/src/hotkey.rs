//! The global shortcuts that run Fix, Review and Rewrite: how they are written, what each
//! platform starts with and which ones gram refuses to bind. Binding them is the platform's job.

use std::fmt;

use crate::Trigger;

/// How a desktop delivers global shortcuts. It decides the defaults and the reserved chords.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyPlatform {
    /// Binds in Hyprland's own config.
    Hyprland,
    /// The XDG GlobalShortcuts portal (GNOME, KDE).
    Portal,
    /// A macOS event tap.
    MacOs,
}

impl HotkeyPlatform {
    /// The platform this build binds shortcuts on. Linux support is Hyprland today.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Hyprland
        }
    }
}

/// A key with the modifiers held for it. [`Display`](fmt::Display) writes `Super+Shift+.`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Chord {
    super_key: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    /// The canonical name, such as `.`, `R`, `F9` or `PageDown`.
    key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordError {
    /// Nothing but modifiers.
    NoKey,
    UnknownKey,
    /// Pressing the key alone would stop it from typing.
    NeedsModifier,
    /// Apps or the system rely on this shortcut. The text says what for.
    Reserved(&'static str),
}

impl fmt::Display for ChordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey => formatter.write_str("add a key to the modifiers"),
            Self::UnknownKey => formatter.write_str("gram cannot bind that key"),
            Self::NeedsModifier => formatter.write_str("hold Super, Ctrl or Alt with the key"),
            Self::Reserved(use_) => write!(formatter, "that shortcut is reserved for {use_}"),
        }
    }
}

impl std::error::Error for ChordError {}

/// Names a key can be written with, and the one gram writes. Matching ignores ASCII case.
const NAMED_KEYS: &[(&str, &[&str])] = &[
    (".", &["period"]),
    (",", &["comma"]),
    ("/", &["slash"]),
    (";", &["semicolon"]),
    ("'", &["apostrophe"]),
    ("[", &["bracketleft"]),
    ("]", &["bracketright"]),
    ("\\", &["backslash"]),
    ("-", &["minus"]),
    ("=", &["equal"]),
    ("`", &["grave"]),
    ("Space", &[]),
    ("Return", &["enter"]),
    ("Tab", &[]),
    ("Escape", &["esc"]),
    ("BackSpace", &[]),
    ("Delete", &["del"]),
    ("Insert", &[]),
    ("Home", &[]),
    ("End", &[]),
    ("PageUp", &["page_up", "prior"]),
    ("PageDown", &["page_down", "next"]),
    ("Left", &[]),
    ("Right", &[]),
    ("Up", &[]),
    ("Down", &[]),
    ("Print", &[]),
];

/// The highest function key gram binds.
const LAST_FUNCTION_KEY: u8 = 24;

fn function_key(key: &str) -> Option<u8> {
    let digits = key.strip_prefix(['F', 'f'])?;
    if digits.starts_with(['0', '+']) {
        return None;
    }
    digits
        .parse()
        .ok()
        .filter(|number| (1..=LAST_FUNCTION_KEY).contains(number))
}

fn canonical_key(key: &str) -> Option<String> {
    let mut chars = key.chars();
    if let (Some(only), None) = (chars.next(), chars.next())
        && only.is_ascii_alphanumeric()
    {
        return Some(only.to_ascii_uppercase().to_string());
    }
    if let Some(number) = function_key(key) {
        return Some(format!("F{number}"));
    }
    NAMED_KEYS
        .iter()
        .find(|(name, aliases)| {
            name.eq_ignore_ascii_case(key)
                || aliases.iter().any(|alias| alias.eq_ignore_ascii_case(key))
        })
        .map(|(name, _)| (*name).to_owned())
}

#[derive(Clone, Copy)]
enum Modifier {
    Super,
    Ctrl,
    Alt,
    Shift,
}

fn modifier(name: &str) -> Option<Modifier> {
    Some(match name.to_ascii_lowercase().as_str() {
        "super" | "cmd" | "command" | "meta" | "win" | "logo" => Modifier::Super,
        "ctrl" | "control" => Modifier::Ctrl,
        "alt" | "option" | "opt" => Modifier::Alt,
        "shift" => Modifier::Shift,
        _ => return None,
    })
}

impl Chord {
    /// Reads `Super+Shift+.`, ignoring case and spaces. Key names such as `period` read too.
    /// A chord that parses may still be one [`Chord::check`] refuses to bind.
    pub fn parse(text: &str) -> Result<Self, ChordError> {
        if text.trim().is_empty() {
            return Err(ChordError::NoKey);
        }
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let key = parts.pop().ok_or(ChordError::NoKey)?;
        let mut chord = Self {
            super_key: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: String::new(),
        };
        for part in parts {
            match modifier(part).ok_or(ChordError::UnknownKey)? {
                Modifier::Super => chord.super_key = true,
                Modifier::Ctrl => chord.ctrl = true,
                Modifier::Alt => chord.alt = true,
                Modifier::Shift => chord.shift = true,
            }
        }
        if modifier(key).is_some() {
            return Err(ChordError::NoKey);
        }
        chord.key = canonical_key(key).ok_or(ChordError::UnknownKey)?;
        Ok(chord)
    }

    pub fn super_key(&self) -> bool {
        self.super_key
    }

    pub fn ctrl(&self) -> bool {
        self.ctrl
    }

    pub fn alt(&self) -> bool {
        self.alt
    }

    pub fn shift(&self) -> bool {
        self.shift
    }

    /// The canonical key name, without modifiers.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Whether gram may bind this chord on `platform`.
    pub fn check(&self, platform: HotkeyPlatform) -> Result<(), ChordError> {
        if let Some(use_) = self.reserved(platform) {
            return Err(ChordError::Reserved(use_));
        }
        // Of the keys alone, only function keys do not type. F1 to F12 are reserved above.
        let modified = self.super_key || self.ctrl || self.alt;
        if !modified && function_key(&self.key).is_none() {
            return Err(ChordError::NeedsModifier);
        }
        Ok(())
    }

    fn reserved(&self, platform: HotkeyPlatform) -> Option<&'static str> {
        let key = self.key.as_str();
        if key == "Escape" {
            return Some("cancelling");
        }
        if key == "Tab" && (self.alt || self.super_key) {
            return Some("switching windows");
        }
        if key == "Tab" && self.ctrl {
            return Some("switching tabs");
        }
        let bare = !(self.super_key || self.ctrl || self.alt || self.shift);
        if bare && function_key(key).is_some_and(|number| number <= 12) {
            return Some("apps' own function keys");
        }
        if key == "F4" && self.alt && !self.ctrl && !self.super_key {
            return Some("closing windows");
        }
        if platform != HotkeyPlatform::MacOs && self.ctrl && self.alt {
            if key == "Delete" {
                return Some("the system");
            }
            if function_key(key).is_some_and(|number| number <= 12) {
                return Some("switching consoles");
            }
        }
        let mac = platform == HotkeyPlatform::MacOs;
        let (primary, other) = if mac {
            (self.super_key, self.ctrl)
        } else {
            (self.ctrl, self.super_key)
        };
        if !primary || other || self.alt {
            return None;
        }
        if matches!(key, "A" | "C" | "V" | "X" | "Y" | "Z") {
            return Some("editing text");
        }
        if self.shift {
            return None;
        }
        match key {
            "S" | "W" | "Q" => Some("saving, closing and quitting"),
            "H" | "M" if mac => Some("hiding and minimising windows"),
            "." if mac => Some("Cancel"),
            "Space" if mac => Some("Spotlight"),
            _ => None,
        }
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.super_key, "Super+"),
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if held {
                formatter.write_str(name)?;
            }
        }
        formatter.write_str(&self.key)
    }
}

/// The shortcut for each action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hotkeys {
    fix: Chord,
    review: Chord,
    rewrite: Chord,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeysError {
    Chord(Trigger, ChordError),
    Duplicate(Trigger, Trigger),
}

impl fmt::Display for HotkeysError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Chord(trigger, error) => write!(formatter, "{}: {error}", trigger.name()),
            Self::Duplicate(first, second) => write!(
                formatter,
                "{} and {} cannot share a shortcut",
                first.name(),
                second.name()
            ),
        }
    }
}

impl std::error::Error for HotkeysError {}

impl Hotkeys {
    /// What gram binds until the user chooses otherwise.
    ///
    /// Hyprland leaves `Super+.` free. GNOME and KDE open the emoji picker with it, and
    /// `Cmd+.` means Cancel on macOS, so those two start on `Ctrl+Alt`.
    pub fn defaults(platform: HotkeyPlatform) -> Self {
        let [fix, review, rewrite] = match platform {
            HotkeyPlatform::Hyprland => ["Super+.", "Super+Shift+.", "Super+Alt+."],
            HotkeyPlatform::Portal | HotkeyPlatform::MacOs => {
                ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"]
            }
        }
        .map(|text| Chord::parse(text).expect("a default shortcut parses"));
        Self {
            fix,
            review,
            rewrite,
        }
    }

    pub fn get(&self, trigger: Trigger) -> &Chord {
        match trigger {
            Trigger::Fix => &self.fix,
            Trigger::Review => &self.review,
            Trigger::Rewrite => &self.rewrite,
        }
    }

    /// Change one shortcut. [`Hotkeys::validate`] says whether the set can be bound.
    pub fn set(&mut self, trigger: Trigger, chord: Chord) {
        match trigger {
            Trigger::Fix => self.fix = chord,
            Trigger::Review => self.review = chord,
            Trigger::Rewrite => self.rewrite = chord,
        }
    }

    /// Every chord must be bindable on `platform`, and no two actions may share one.
    pub fn validate(&self, platform: HotkeyPlatform) -> Result<(), HotkeysError> {
        for (index, trigger) in Trigger::ALL.into_iter().enumerate() {
            let chord = self.get(trigger);
            chord
                .check(platform)
                .map_err(|error| HotkeysError::Chord(trigger, error))?;
            if let Some(earlier) = Trigger::ALL[..index]
                .iter()
                .find(|earlier| self.get(**earlier) == chord)
            {
                return Err(HotkeysError::Duplicate(*earlier, trigger));
            }
        }
        Ok(())
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self::defaults(HotkeyPlatform::current())
    }
}
