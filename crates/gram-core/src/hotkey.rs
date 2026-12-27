//! The global shortcuts that run Fix, Review and Rewrite: how they are written and compared.
//! What a desktop starts with and refuses to bind is its platform adapter's
//! [`HotkeyPolicy`]. Binding them is the adapter's job too.

use std::{fmt, sync::Arc};

use crate::{PlatformAdapter, Trigger};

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
    /// A chord that parses may still be one [`HotkeyPolicy::check`] refuses to bind.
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

    /// The number of a function key, `None` for any other key.
    pub fn function_number(&self) -> Option<u8> {
        function_key(&self.key)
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

/// Where setup reads the configured shortcuts. An error means they cannot be trusted, so
/// setup binds nothing rather than falling back to the defaults.
pub type HotkeySource = Arc<dyn Fn() -> Result<Hotkeys, String> + Send + Sync>;

/// The shortcuts the user chose. An action left out keeps the platform's default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HotkeyOverrides {
    fix: Option<Chord>,
    review: Option<Chord>,
    rewrite: Option<Chord>,
}

impl HotkeyOverrides {
    pub fn get(&self, trigger: Trigger) -> Option<&Chord> {
        match trigger {
            Trigger::Fix => self.fix.as_ref(),
            Trigger::Review => self.review.as_ref(),
            Trigger::Rewrite => self.rewrite.as_ref(),
        }
    }

    pub fn set(&mut self, trigger: Trigger, chord: Chord) {
        match trigger {
            Trigger::Fix => self.fix = Some(chord),
            Trigger::Review => self.review = Some(chord),
            Trigger::Rewrite => self.rewrite = Some(chord),
        }
    }
}

/// One shortcut backend's rules: what it binds until the user chooses, and the chords apps
/// or the system rely on there. Each platform adapter supplies its own.
#[derive(Clone, Copy, Debug)]
pub struct HotkeyPolicy {
    /// The backend's name, which tells policies apart.
    pub backend: &'static str,
    /// The default chords for Fix, Review and Rewrite.
    pub default_chords: [&'static str; 3],
    /// Previous defaults for actions displaced by a saved shortcut after an upgrade.
    pub previous_default_chords: Option<[&'static str; 3]>,
    /// What a chord is reserved for, if gram must not bind it.
    pub reserved: fn(&Chord) -> Option<&'static str>,
}

impl PartialEq for HotkeyPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.backend == other.backend
            && self.default_chords == other.default_chords
            && self.previous_default_chords == other.previous_default_chords
    }
}

impl Eq for HotkeyPolicy {}

impl HotkeyPolicy {
    /// What gram binds until the user chooses otherwise.
    pub fn defaults(&self) -> Hotkeys {
        let [fix, review, rewrite] = self
            .default_chords
            .map(|text| Chord::parse(text).expect("a default shortcut parses"));
        Hotkeys::new(fix, review, rewrite)
    }

    /// The defaults with the user's choices over them.
    pub fn resolve(&self, chosen: &HotkeyOverrides) -> Hotkeys {
        let mut hotkeys = self.defaults();
        for (index, trigger) in Trigger::ALL.into_iter().enumerate() {
            if let Some(chord) = chosen.get(trigger) {
                hotkeys.set(trigger, chord.clone());
            } else if let Some(previous) = self.previous_default_chords
                && Trigger::ALL
                    .iter()
                    .any(|&other| chosen.get(other) == Some(hotkeys.get(trigger)))
            {
                // Never move an explicit shortcut. Validation still rejects a
                // conflict with the previous default or between saved choices.
                hotkeys.set(
                    trigger,
                    Chord::parse(previous[index]).expect("a previous default parses"),
                );
            }
        }
        hotkeys
    }

    /// Whether gram may bind this chord.
    pub fn check(&self, chord: &Chord) -> Result<(), ChordError> {
        if let Some(use_) = (self.reserved)(chord) {
            return Err(ChordError::Reserved(use_));
        }
        // Of the keys alone, only function keys do not type.
        let modified = chord.super_key || chord.ctrl || chord.alt;
        if !modified && chord.function_number().is_none() {
            return Err(ChordError::NeedsModifier);
        }
        Ok(())
    }

    /// Every chord must be bindable, and no two actions may share one.
    pub fn validate(&self, hotkeys: &Hotkeys) -> Result<(), HotkeysError> {
        for trigger in Trigger::ALL {
            self.check(hotkeys.get(trigger))
                .map_err(|error| HotkeysError::Chord(trigger, error))?;
        }
        hotkeys.distinct()
    }
}

/// The key the platform reports for `trigger`, or the configured one when it cannot say.
pub(crate) async fn hotkey_label(
    platform: &impl PlatformAdapter,
    chosen: &HotkeyOverrides,
    trigger: Trigger,
) -> String {
    platform.bind_label(trigger).await.unwrap_or_else(|_| {
        platform
            .hotkey_policy()
            .resolve(chosen)
            .get(trigger)
            .to_string()
    })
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
    pub fn new(fix: Chord, review: Chord, rewrite: Chord) -> Self {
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

    /// Change one shortcut. [`HotkeyPolicy::validate`] says whether the set can be bound.
    pub fn set(&mut self, trigger: Trigger, chord: Chord) {
        match trigger {
            Trigger::Fix => self.fix = chord,
            Trigger::Review => self.review = chord,
            Trigger::Rewrite => self.rewrite = chord,
        }
    }

    /// No two actions may share a shortcut.
    pub fn distinct(&self) -> Result<(), HotkeysError> {
        for (index, trigger) in Trigger::ALL.into_iter().enumerate() {
            if let Some(earlier) = Trigger::ALL[..index]
                .iter()
                .find(|earlier| self.get(**earlier) == self.get(trigger))
            {
                return Err(HotkeysError::Duplicate(*earlier, trigger));
            }
        }
        Ok(())
    }
}
