//! gram's global shortcuts in Hyprland: the lines setup writes, what Hyprland has bound,
//! and applying a changed shortcut. A child of `setup` so it shares its consented writes.

use std::{path::Path, sync::Arc};

use gram_core::{
    Chord, Hotkeys, Trigger,
    platform::{PlatformError, PlatformResult},
};

use super::{
    ChangeKind, Consent, LiveBind, OmarchySetup, PlannedChange, SetupHost, has_require, read,
    shell_quote,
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

/// Why gram will not rewrite or delete an edited `gram.lua`.
pub(super) const HAND_EDITED: &str = "hypr/gram.lua has edits gram did not make. Move your own binds to hyprland.lua, then try again.";

/// The action a line binds, if the line is exactly one gram writes for `gram_bin`.
fn generated_bind(line: &str, gram_bin: &Path) -> Option<Trigger> {
    let (written, _) = line.strip_prefix("hl.bind(\"")?.split_once('"')?;
    let chord = hyprland_chord(&Chord::parse(written).ok()?);
    Trigger::ALL
        .into_iter()
        .find(|trigger| line == super::lua_bind_line(&chord, *trigger, gram_bin))
}

/// Whether `text` holds only what gram writes: its layer rule and one bind for each
/// action, with any shortcuts. Blank lines do not count. Anything else is the user's.
pub(super) fn gram_generated(text: &str, gram_bin: &Path) -> bool {
    let mut bound = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if line == LAYER_RULE {
            continue;
        }
        match generated_bind(line, gram_bin) {
            Some(trigger) if !bound.contains(&trigger) => bound.push(trigger),
            _ => return false,
        }
    }
    bound.len() == Trigger::ALL.len()
}

/// Whether gram may replace or delete a `gram.lua` holding `text`.
pub(super) fn may_replace(text: &str, gram_bin: &Path) -> bool {
    text.trim().is_empty() || gram_generated(text, gram_bin)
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
    /// Read the configured shortcuts from `source`. Without one, setup uses the defaults.
    pub fn with_hotkeys(mut self, source: HotkeySource) -> Self {
        self.hotkeys = Some(source);
        self
    }

    pub(super) fn configured_hotkeys(&self) -> Result<Hotkeys, String> {
        match &self.hotkeys {
            Some(source) => source(),
            None => Ok(Hotkeys::default()),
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
        let hotkeys = self.configured_hotkeys()?;
        if hotkeys != *shown {
            return Err("Your shortcuts changed in the meantime. Apply them again.".into());
        }
        if self.uses_hyprland_conf() {
            return Err(
                "gram does not edit hyprland.conf. Copy the new bind lines from Setup.".into(),
            );
        }
        if !self.omarchy() || !has_require(&read(&self.hyprland_lua())?) {
            return Err("gram's keys are not set up in Hyprland yet. Fix Keys on Setup.".into());
        }
        let clashes = new_clashes(&self.host.live_binds().await?, &hotkeys);
        if !clashes.is_empty() {
            return Err(format!("{}. Choose another shortcut.", clashes.join(". ")));
        }
        self.clear_error("keys");
        self.fix_keys(&mut ApplyOnly(consent)).await?;
        match live_key_gap(&self.host.live_binds().await?, &hotkeys) {
            Some(gap) => Err(format!("Hyprland did not take the new shortcuts: {gap}")),
            None => Ok(()),
        }
    }
}
