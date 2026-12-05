//! gram's global shortcuts in Hyprland: the lines setup writes, what Hyprland has bound,
//! and applying a changed shortcut. A child of `setup` so it shares its consented writes.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use gram_core::{
    Chord, Hotkeys, Trigger,
    platform::{PlatformError, PlatformResult},
};

use super::{
    ChangeKind, Consent, LiveBind, OmarchySetup, PlannedChange, SetupHost, has_require, own_change,
    read, shell_quote, write_atomic, write_error,
};

/// Where setup reads the configured shortcuts. An error means they cannot be trusted, so
/// setup binds nothing rather than falling back to the defaults.
pub type HotkeySource = Arc<dyn Fn() -> Result<Hotkeys, String> + Send + Sync>;

/// One gram shortcut as configured and as Hyprland has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundKey {
    pub trigger: Trigger,
    pub configured: Chord,
    /// The label Hyprland reports for gram's bind, if one is loaded. An error means
    /// Hyprland could not be asked, which says nothing about the bind.
    pub live: PlatformResult<Option<String>>,
}

/// Hyprland's (xkb) name for a chord's key.
fn key_name(key: &str) -> String {
    match key {
        "." => "PERIOD".into(),
        "," => "COMMA".into(),
        "/" => "SLASH".into(),
        ";" => "SEMICOLON".into(),
        "'" => "APOSTROPHE".into(),
        "[" => "BRACKETLEFT".into(),
        "]" => "BRACKETRIGHT".into(),
        "\\" => "BACKSLASH".into(),
        "-" => "MINUS".into(),
        "=" => "EQUAL".into(),
        "`" => "GRAVE".into(),
        "PageUp" => "PAGE_UP".into(),
        "PageDown" => "PAGE_DOWN".into(),
        _ => key.to_ascii_uppercase(),
    }
}

fn modifier_names(chord: &Chord) -> impl Iterator<Item = &'static str> {
    [
        (chord.super_key(), "SUPER"),
        (chord.ctrl(), "CTRL"),
        (chord.alt(), "ALT"),
        (chord.shift(), "SHIFT"),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
}

/// The chord as `hl.bind` writes it, such as `SUPER + SHIFT + PERIOD`.
pub fn hyprland_chord(chord: &Chord) -> String {
    let mut parts: Vec<String> = modifier_names(chord).map(str::to_owned).collect();
    parts.push(key_name(chord.key()));
    parts.join(" + ")
}

/// The line for an unmanaged `hyprland.conf`, which the user pastes.
fn conf_line(chord: &Chord, trigger: Trigger, gram_bin: &Path) -> String {
    format!(
        "bindd = {}, {}, {}, exec, {} trigger {}",
        modifier_names(chord).collect::<Vec<_>>().join(" "),
        key_name(chord.key()).to_ascii_lowercase(),
        crate::bind_description(trigger),
        shell_quote(gram_bin),
        super::trigger_command(trigger)
    )
}

pub(super) fn conf_lines(hotkeys: &Hotkeys, gram_bin: &Path) -> Vec<String> {
    Trigger::ALL
        .into_iter()
        .map(|trigger| conf_line(hotkeys.get(trigger), trigger, gram_bin))
        .collect()
}

/// The last line of gram's Hyprland file.
const LAYER_RULE: &str = "hl.layer_rule({ name = \"gram_status\", match = { namespace = \"gram-status\" }, no_anim = true })";

/// Why gram will not rewrite an edited `gram.lua`.
pub(super) const HAND_EDITED: &str = "hypr/gram.lua has edits gram did not make, so gram will not change it. Move your own binds to hyprland.lua, delete hypr/gram.lua, then run Fix on Keys.";

/// Added to the `hyprland.lua` consent when an edited `gram.lua` will be left behind.
pub(super) const KEPT_BINDS_STOP: &str = "hypr/gram.lua has edits gram did not make, so it stays. Without this require line, Hyprland stops loading the binds in it on the next reload.";

/// Why an Apply for an outdated set does nothing.
const CHANGED_MEANWHILE: &str = "Your shortcuts changed in the meantime. Apply them again.";

/// gram's Hyprland file exactly as releases that kept no record of it wrote it, for the
/// install at `gram_bin`. An existing install is recognised by these bytes.
fn unrecorded_default(gram_bin: &Path) -> String {
    let binds: String = [
        ("SUPER + PERIOD", Trigger::Fix),
        ("SUPER + SHIFT + PERIOD", Trigger::Review),
        ("SUPER + ALT + PERIOD", Trigger::Rewrite),
    ]
    .into_iter()
    .map(|(chord, trigger)| super::lua_bind_line(chord, trigger, gram_bin) + "\n")
    .collect();
    format!("{binds}{LAYER_RULE}\n")
}

/// gram's whole Hyprland file.
pub(super) fn gram_lua(hotkeys: &Hotkeys, gram_bin: &Path) -> String {
    let mut lua = String::new();
    for trigger in Trigger::ALL {
        lua.push_str(&super::lua_bind_line(
            &hyprland_chord(hotkeys.get(trigger)),
            trigger,
            gram_bin,
        ));
        lua.push('\n');
    }
    lua.push_str(LAYER_RULE);
    lua.push('\n');
    lua
}

fn is(bind: &LiveBind, chord: &Chord) -> bool {
    Chord::parse(&bind.label).is_ok_and(|bound| bound == *chord)
}

fn is_gram(bind: &LiveBind) -> bool {
    Trigger::ALL
        .into_iter()
        .any(|trigger| bind.description == crate::bind_description(trigger))
}

fn live(binds: &[LiveBind], trigger: Trigger) -> Option<&LiveBind> {
    binds
        .iter()
        .find(|bind| bind.description == crate::bind_description(trigger))
}

/// Why Hyprland's binds do not match the configured shortcuts, if they do not.
pub(super) fn live_key_gap(binds: &[LiveBind], hotkeys: &Hotkeys) -> Option<String> {
    let mut missing = Vec::new();
    let mut wrong = Vec::new();
    for trigger in Trigger::ALL {
        let description = crate::bind_description(trigger);
        let chord = hotkeys.get(trigger);
        match live(binds, trigger) {
            Some(bind) if is(bind, chord) => {}
            Some(bind) => wrong.push(format!(
                "{description} is bound to {}, not {chord}",
                bind.label
            )),
            None => missing.push(description),
        }
    }
    if !missing.is_empty() {
        return Some(format!(
            "{} is not loaded in Hyprland. gram.lua did not load",
            missing.join(", ")
        ));
    }
    (!wrong.is_empty()).then(|| wrong.join(". "))
}

fn clash(bind: &LiveBind) -> String {
    if bind.description.is_empty() {
        format!("{} is already bound in Hyprland", bind.label)
    } else {
        format!("{} is already bound to {}", bind.label, bind.description)
    }
}

/// Other binds on gram's chords. Hyprland runs every bind on a chord.
pub(super) fn bind_clashes(binds: &[LiveBind], hotkeys: &Hotkeys) -> Vec<String> {
    binds
        .iter()
        .filter(|bind| {
            !is_gram(bind)
                && Trigger::ALL
                    .into_iter()
                    .any(|trigger| is(bind, hotkeys.get(trigger)))
        })
        .map(clash)
        .collect()
}

/// Clashes on chords gram does not hold yet. A shortcut that already works is left to
/// setup's warning.
fn new_clashes(binds: &[LiveBind], hotkeys: &Hotkeys) -> Vec<String> {
    let changed: Vec<&Chord> = Trigger::ALL
        .into_iter()
        .filter(|trigger| {
            !live(binds, *trigger).is_some_and(|bind| is(bind, hotkeys.get(*trigger)))
        })
        .map(|trigger| hotkeys.get(trigger))
        .collect();
    binds
        .iter()
        .filter(|bind| !is_gram(bind) && changed.iter().any(|chord| is(bind, chord)))
        .map(clash)
        .collect()
}

/// Approves gram's own file and the Hyprland reload the user asked for by applying their
/// shortcuts. It never approves a change to the user's own files.
struct ApplyOnly<'a, C>(&'a mut C);

impl<C: Consent> Consent for ApplyOnly<'_, C> {
    fn approve(&mut self, change: PlannedChange) -> bool {
        change.kind != ChangeKind::User && self.0.approve(change)
    }

    fn notify(&mut self, message: &str) {
        self.0.notify(message);
    }
}

impl<H: SetupHost> OmarchySetup<H> {
    /// The exact bytes of the `gram.lua` gram last wrote.
    fn written_record(&self) -> PathBuf {
        self.dirs.data.join("gram/hypr-gram.lua.written")
    }

    /// Whether `current` is, byte for byte, a file gram wrote. Only such a file may be
    /// replaced or deleted.
    fn wrote_gram_lua(&self, current: &str) -> bool {
        fs::read_to_string(self.written_record()).is_ok_and(|written| written == current)
            || current == unrecorded_default(&self.gram_bin())
    }

    fn record_gram_lua(&self, contents: &str) -> Result<(), String> {
        let record = self.written_record();
        if fs::read_to_string(&record).is_ok_and(|written| written == contents) {
            return Ok(());
        }
        write_atomic(&record, contents)
    }

    /// An existing `gram.lua` that holds something other than gram's own bytes.
    pub(super) fn keeps_gram_lua(&self) -> bool {
        let path = self.gram_lua();
        path.is_file() && read(&path).is_ok_and(|current| !self.wrote_gram_lua(&current))
    }

    /// The user edited `gram.lua`, and it is not already what gram would write.
    pub(super) fn gram_lua_edited(&self) -> bool {
        let Ok(hotkeys) = self.configured_hotkeys() else {
            return false;
        };
        let wanted = gram_lua(&hotkeys, &self.gram_bin());
        self.keeps_gram_lua() && read(&self.gram_lua()).is_ok_and(|current| current != wanted)
    }

    /// Make `gram.lua` hold `lua`, with consent. Returns whether it was written. A file
    /// with the user's edits is refused and left as it is.
    pub(super) fn write_gram_lua(
        &self,
        lua: &str,
        consent: &mut impl Consent,
    ) -> Result<bool, String> {
        let path = self.gram_lua();
        let exists = path.exists();
        let current = read(&path)?;
        if exists && current == lua {
            self.record_gram_lua(lua)?;
            return Ok(false);
        }
        if exists && !self.wrote_gram_lua(&current) {
            return Err(HAND_EDITED.into());
        }
        if !self.write_own(consent, &path, lua, lua)? {
            return Ok(false);
        }
        self.record_gram_lua(lua)?;
        Ok(true)
    }

    /// Delete `gram.lua` and its record, with consent, if the file is gram's. Returns
    /// whether the file was deleted. A file with the user's edits stays, and says why.
    pub(super) fn remove_gram_lua(&self, consent: &mut impl Consent) -> Result<bool, String> {
        let path = self.gram_lua();
        let mut removed = false;
        if path.is_file() {
            if !self.wrote_gram_lua(&read(&path)?) {
                consent.notify(&format!(
                    "Left {} in place: it has edits gram did not make. Hyprland no longer loads it, so move your own binds to hyprland.lua.",
                    path.display()
                ));
                return Ok(false);
            }
            if !consent.approve(own_change(&path, "Remove gram's Hyprland key file.")) {
                return Ok(false);
            }
            fs::remove_file(&path).map_err(|error| write_error(&path, error))?;
            removed = true;
        }
        let record = self.written_record();
        if record.is_file() {
            fs::remove_file(&record).map_err(|error| write_error(&record, error))?;
        }
        Ok(removed)
    }

    /// The configured shortcuts must still be the set the user approved.
    fn still_configured(&self, shown: &Hotkeys) -> Result<(), String> {
        if self.configured_hotkeys()? == *shown {
            Ok(())
        } else {
            Err(CHANGED_MEANWHILE.into())
        }
    }

    /// Read the configured shortcuts from `source`. Without one, setup uses the defaults.
    pub fn with_hotkeys(mut self, source: HotkeySource) -> Self {
        self.hotkeys = Some(source);
        self
    }

    pub(super) fn configured_hotkeys(&self) -> Result<Hotkeys, String> {
        match &self.hotkeys {
            Some(source) => source(),
            None => Ok(crate::hotkey_policy().defaults()),
        }
    }

    /// Each shortcut as configured and as Hyprland has it.
    pub async fn bound_keys(&self) -> Result<Vec<BoundKey>, String> {
        let hotkeys = self.configured_hotkeys()?;
        let binds = self
            .host
            .live_binds()
            .await
            .map_err(|_| PlatformError::Unavailable);
        Ok(Trigger::ALL
            .into_iter()
            .map(|trigger| BoundKey {
                trigger,
                configured: hotkeys.get(trigger).clone(),
                live: binds
                    .as_ref()
                    .map(|binds| live(binds, trigger).map(|bind| bind.label.clone()))
                    .map_err(|error| *error),
            })
            .collect())
    }

    /// Rebind gram's keys after the user changed them: rewrite gram's Hyprland file, reload
    /// Hyprland and check the new binds are live. `shown` is the set the user saw when they
    /// asked. This only works where setup already added gram to Hyprland.
    pub async fn apply_hotkeys(
        &self,
        shown: &Hotkeys,
        consent: &mut impl Consent,
    ) -> Result<(), String> {
        self.still_configured(shown)?;
        if self.uses_hyprland_conf() {
            return Err(
                "gram does not edit hyprland.conf. Copy the new bind lines from Setup.".into(),
            );
        }
        if !self.omarchy() || !has_require(&read(&self.hyprland_lua())?) {
            return Err("gram's keys are not set up in Hyprland yet. Fix Keys on Setup.".into());
        }
        let binds = self.host.live_binds().await?;
        // Asking takes time: the settings may have changed under the user's approval.
        self.still_configured(shown)?;
        let clashes = new_clashes(&binds, shown);
        if !clashes.is_empty() {
            return Err(format!("{}. Choose another shortcut.", clashes.join(". ")));
        }
        self.clear_error("keys");
        self.bind_keys(shown, &mut ApplyOnly(consent)).await?;
        match live_key_gap(&self.host.live_binds().await?, shown) {
            Some(gap) => Err(format!("Hyprland did not take the new shortcuts: {gap}")),
            None => Ok(()),
        }
    }
}
