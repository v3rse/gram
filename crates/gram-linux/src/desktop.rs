//! Discover and edit Electron launchers without starting the app.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
};

use serde::{Deserialize, Serialize};

use super::{FLAG, split_keep};

const ENTRY: &str = "[Desktop Entry]";
const ENABLED: &str = "ACCESSIBILITY_ENABLED=1";
const ENV_KEY: &str = "ACCESSIBILITY_ENABLED=";
const TAG: &str = "# gram";

/// Password managers gram never offers to change. Renderer accessibility would
/// expose their windows to every client on the accessibility bus.
const PASSWORD_MANAGERS: [&str; 6] = [
    "1password",
    "bitwarden",
    "keepassxc",
    "protonpass",
    "enpass",
    "dashlane",
];

#[derive(Clone, Debug)]
pub(super) struct Launcher {
    pub id: String,
    pub path: PathBuf,
    pub source: String,
    pub name: String,
    pub group: String,
    class: String,
    program: String,
    pub no_display: bool,
}

impl Launcher {
    fn from_file(id: String, path: PathBuf, inspector: &Path) -> Option<Self> {
        let source = fs::read_to_string(&path).ok()?;
        let entry = properties(&source);
        if entry.get("Type") != Some(&"Application") || truth(&entry, "Hidden") {
            return None;
        }
        let exec = Exec::parse(entry.get("Exec")?)?;
        let program = exec.program();
        let executable = Path::new(&program);
        let basename = executable.file_name()?.to_str()?;
        if matches!(
            basename,
            "omarchy-launch-webapp" | "flatpak" | "snap" | "sh" | "bash"
        ) {
            return None;
        }
        let installed = resolve_program(executable);
        let name = entry.get("Name").copied().unwrap_or(&id).to_owned();
        let class = entry
            .get("StartupWMClass")
            .copied()
            .unwrap_or("")
            .to_owned();
        let installed_name = installed
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str());
        if [id.trim_end_matches(".desktop"), &name, &class, basename]
            .into_iter()
            .chain(installed_name)
            .any(password_manager)
        {
            return None;
        }
        if !known_launcher(&id, basename)
            && !truth(&entry, "X-Electron")
            && !electron_runtime(basename)
            && !installed
                .as_deref()
                .is_some_and(|program| contains_browser_runtime(program, inspector))
        {
            return None;
        }
        let no_display = truth(&entry, "NoDisplay");
        let group = if electron_runtime(basename) {
            // Different applications share a system Electron binary.
            id.clone()
        } else {
            installed
                .as_deref()
                .unwrap_or(executable)
                .to_string_lossy()
                .into_owned()
        };
        Some(Self {
            id,
            path,
            source,
            name,
            group,
            class,
            program,
            no_display,
        })
    }

    /// The window classes this app's windows can carry.
    pub fn class_names(&self) -> impl Iterator<Item = &str> {
        [
            Some(self.class.as_str()),
            Some(self.name.as_str()),
            self.id.strip_suffix(".desktop"),
            // A shared runtime's name does not identify one app.
            program_stem(&self.program).filter(|name| !electron_runtime(name)),
        ]
        .into_iter()
        .flatten()
        .filter(|name| !name.is_empty())
    }

    pub fn matches_class(&self, class: &str) -> bool {
        let class = class.trim();
        self.class_names()
            .any(|name| name.eq_ignore_ascii_case(class))
    }

    pub fn ready(&self) -> bool {
        override_text(&self.source, Some(&self.program), false) == self.source
    }

    pub fn override_text(&self) -> String {
        override_text(&self.source, Some(&self.program), true)
    }

    pub fn managed(&self) -> bool {
        managed(&self.source)
    }
}

fn program_stem(program: &str) -> Option<&str> {
    let path = Path::new(program);
    let name = path.file_name()?.to_str()?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("AppImage"))
    {
        path.file_stem()?.to_str()
    } else {
        Some(name)
    }
}

/// Whether a desktop ID, name, window class or program names a password manager.
/// A name must start on a word boundary, so `OpenPass` is not Enpass.
fn password_manager(text: &str) -> bool {
    let words: Vec<_> = text
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    (0..words.len()).any(|start| {
        let rest = words[start..].concat();
        PASSWORD_MANAGERS.iter().any(|name| rest.starts_with(name))
    })
}

pub(super) fn discover(roots: &[PathBuf], inspector: &Path) -> Vec<Launcher> {
    let mut entries = BTreeMap::new();
    for root in roots {
        for (id, path) in desktop_files(root) {
            // A hidden or unrelated user file still masks the system entry with the same ID.
            entries.entry(id).or_insert(path);
        }
    }
    entries
        .into_iter()
        .filter_map(|(id, path)| Launcher::from_file(id, path, inspector))
        .collect()
}

pub(super) fn desktop_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(dir) = directories.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                directories.push(path);
            } else if path.extension().is_some_and(|ext| ext == "desktop")
                && let Ok(relative) = path.strip_prefix(root)
                && let Some(relative) = relative.to_str()
            {
                files.push((relative.replace('/', "-"), path));
            }
        }
    }
    files.sort_unstable_by(|a, b| a.1.cmp(&b.1));
    files
}

pub(super) fn hidden(source: &str) -> bool {
    truth(&properties(source), "Hidden")
}

fn properties(source: &str) -> HashMap<&str, &str> {
    let mut lines = source
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != ENTRY);
    let _ = lines.next();
    lines
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| {
            if line.starts_with('#') {
                return None;
            }
            line.split_once('=')
                .map(|(key, value)| (key.trim(), value.trim()))
        })
        .collect()
}

fn value_for<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (name, value) = line.split_once('=')?;
    (name.trim() == key).then(|| value.trim())
}

pub(super) fn has_launch_flags(text: &str) -> bool {
    text.lines().any(|line| {
        value_for(line, "Exec")
            .and_then(Exec::parse)
            .is_some_and(|exec| {
                has_value(&exec.assignments, ENABLED) || has_value(&exec.args, FLAG)
            })
    })
}

fn truth(properties: &HashMap<&str, &str>, key: &str) -> bool {
    properties
        .get(key)
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

/// Keep the launchers supported before discovery, including wrappers with layouts
/// that do not expose Electron resources next to the executable.
fn known_launcher(id: &str, program: &str) -> bool {
    matches!(
        (id, program),
        ("slack.desktop", "slack")
            | ("discord.desktop", "discord" | "Discord")
            | ("obsidian.desktop", "obsidian")
            | ("cursor.desktop" | "cursor-url-handler.desktop", "cursor")
            | ("notion-app.desktop" | "notion-app-enhanced.desktop", _)
            | (
                "signal.desktop" | "signal-desktop.desktop" | "org.signal.Signal.desktop",
                "signal-desktop"
            )
    ) || (matches!(id, "t3code.desktop" | "com.t3tools.T3Code.desktop")
        && (program.to_ascii_lowercase().ends_with(".appimage") || program == "t3code"))
}

fn electron_runtime(basename: &str) -> bool {
    basename
        .strip_prefix("electron")
        .is_some_and(|suffix| suffix.bytes().all(|byte| byte.is_ascii_digit()))
}

fn resolve_program(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return fs::canonicalize(path).ok();
    }
    if path.components().count() != 1 {
        return None;
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| {
            fs::canonicalize(dir.join(path))
                .ok()
                .filter(|path| path.is_file())
        })
}

fn contains_browser_runtime(program: &Path, inspector: &Path) -> bool {
    if program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("AppImage"))
    {
        return appimage_has_browser_runtime(program, inspector);
    }
    let Some(name) = program.file_name() else {
        return false;
    };
    let Some(parent) = program.parent() else {
        return false;
    };
    [
        parent.to_path_buf(),
        Path::new("/usr/lib").join(name),
        Path::new("/usr/share").join(name),
    ]
    .iter()
    .any(|dir| {
        dir.join("resources/app.asar").is_file()
            || dir.join("app.asar").is_file()
            || (dir.join("resources/app/package.json").is_file()
                && dir.join("chrome_crashpad_handler").is_file())
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ImageStamp {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// Answers by inspector and image path.
type ImageCache = Mutex<HashMap<(PathBuf, PathBuf), (ImageStamp, bool)>>;

fn appimage_has_browser_runtime(path: &Path, inspector: &Path) -> bool {
    static CACHE: OnceLock<ImageCache> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let stamp = ImageStamp {
        device: meta.dev(),
        inode: meta.ino(),
        bytes: meta.len(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    };
    let Some(inspector) = resolve_program(inspector) else {
        return false;
    };
    let key = (inspector.clone(), path.to_path_buf());
    if let Some((previous, result)) = cache.lock().unwrap().get(&key)
        && *previous == stamp
    {
        return *result;
    }
    let mut header = [0; 11];
    let found = File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && header.starts_with(b"\x7fELF")
        && &header[8..] == b"AI\x02"
        && image_listing_has_browser_runtime(&inspector, path);
    let mut cache = cache.lock().unwrap();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(key, (stamp, found));
    found
}

fn image_listing_has_browser_runtime(inspector: &Path, path: &Path) -> bool {
    // 7z locates the embedded SquashFS archive. Listing these exact paths neither
    // executes the AppImage nor extracts files from it.
    let Ok(output) = Command::new(inspector)
        .args(["l", "-ba", "-tSquashFS", "-spd", "--"])
        .arg(path)
        .args([
            "resources/app.asar",
            "resources/app/package.json",
            "chrome_crashpad_handler",
            "chrome_100_percent.pak",
            "resources.pak",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let listing = String::from_utf8_lossy(&output.stdout);
    let contains = |path| {
        listing
            .lines()
            .any(|line| line.split_whitespace().last() == Some(path))
    };
    contains("resources/app.asar")
        || (contains("chrome_crashpad_handler")
            && (contains("resources/app/package.json")
                || (contains("chrome_100_percent.pak") && contains("resources.pak"))))
}

/// One `Exec=` argument: the text as written, and what the launcher passes on.
#[derive(Clone)]
struct Token<'a> {
    raw: &'a str,
    value: Cow<'a, str>,
}

impl Token<'static> {
    fn plain(text: &'static str) -> Self {
        Self {
            raw: text,
            value: Cow::Borrowed(text),
        }
    }
}

fn has_value(tokens: &[Token<'_>], value: &str) -> bool {
    tokens.iter().any(|token| token.value == value)
}

fn sets_accessibility(token: &Token<'_>) -> bool {
    token.value.starts_with(ENV_KEY)
}

struct Exec<'a> {
    env: Option<Token<'a>>,
    assignments: Vec<Token<'a>>,
    args: Vec<Token<'a>>,
}

impl<'a> Exec<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut args = split_tokens(line)?.into_iter().peekable();
        let env = args.next_if(|item| matches!(&*item.value, "env" | "/usr/bin/env" | "/bin/env"));
        let mut assignments = Vec::new();
        if env.is_some() {
            // `env` reads every leading operand with a `=` as an assignment.
            while let Some(assignment) = args.next_if(|arg| {
                !arg.value.starts_with('-') && arg.value.find('=').is_some_and(|at| at > 0)
            }) {
                assignments.push(assignment);
            }
        }
        let args: Vec<_> = args.collect();
        if args.first()?.value.starts_with(['-', '%']) {
            return None;
        }
        Some(Self {
            env,
            assignments,
            args,
        })
    }

    fn program(&self) -> String {
        self.args[0].value.clone().into_owned()
    }

    /// Where the app's own arguments end and `--` or a field code begins.
    fn boundary(&self) -> usize {
        self.args
            .iter()
            .skip(1)
            .position(|arg| arg.value == "--" || arg.value.starts_with('%'))
            .map_or(self.args.len(), |index| index + 1)
    }

    fn has_flag(&self) -> bool {
        has_value(&self.args[1..self.boundary()], FLAG)
    }

    fn ready(&self) -> bool {
        self.assignments
            .iter()
            .rfind(|item| sets_accessibility(item))
            .is_some_and(|item| item.value == ENABLED)
            && self.has_flag()
    }

    fn command(env: Option<&Token<'_>>, assignments: &[Token<'_>], args: &[Token<'_>]) -> String {
        env.into_iter()
            .chain(assignments)
            .chain(args)
            .map(|token| token.raw)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn enabled(&self) -> String {
        let mut assignments = self.assignments.clone();
        assignments.retain(|assignment| !sets_accessibility(assignment));
        assignments.insert(0, Token::plain(ENABLED));
        let mut args = self.args.clone();
        if !self.has_flag() {
            args.retain(|arg| arg.value != FLAG);
            let at = args
                .iter()
                .skip(1)
                .position(|arg| arg.value == "--" || arg.value.starts_with('%'))
                .map_or(args.len(), |index| index + 1);
            args.insert(at, Token::plain(FLAG));
        }
        let env = self.env.clone().unwrap_or_else(|| Token::plain("env"));
        Self::command(Some(&env), &assignments, &args)
    }

    /// This command without what the edit from `before` to `after` added, or `None`
    /// when none of it is here.
    fn without_edit(&self, before: &Self, after: &Self) -> Option<String> {
        let mut assignments = self.assignments.clone();
        let mut args = self.args.clone();
        if has_value(&after.assignments, ENABLED) && !has_value(&before.assignments, ENABLED) {
            assignments.retain(|item| item.value != ENABLED);
            if assignments.len() != self.assignments.len()
                && !assignments.iter().any(sets_accessibility)
            {
                // The edit replaced another value of the variable.
                let replaced = before.assignments.iter().filter(|a| sets_accessibility(a));
                assignments.extend(replaced.cloned());
            }
        }
        if after.has_flag() && !before.has_flag() {
            args.retain(|item| item.value != FLAG);
        }
        let command = Self::command(self.env.as_ref(), &assignments, &args);
        if command == Self::command(self.env.as_ref(), &self.assignments, &self.args) {
            return None;
        }
        if before.env.is_none() && assignments.is_empty() {
            return Some(Self::command(None, &assignments, &args));
        }
        Some(command)
    }
}

/// Split an `Exec=` value into arguments, undoing the desktop entry's string escapes
/// and then its quoting. `None` when a quote or escape is left open.
fn split_tokens(exec: &str) -> Option<Vec<Token<'_>>> {
    // String escapes apply to the whole value, before quoting.
    let mut characters = Vec::new();
    let mut rest = exec.char_indices().peekable();
    while let Some((start, ch)) = rest.next() {
        let escape = (ch == '\\')
            .then(|| rest.peek())
            .flatten()
            .and_then(|(_, next)| match next {
                's' => Some(' '),
                'n' => Some('\n'),
                't' => Some('\t'),
                'r' => Some('\r'),
                '\\' => Some('\\'),
                _ => None,
            });
        let ch = match escape {
            Some(decoded) => {
                rest.next();
                decoded
            }
            None => ch,
        };
        let end = rest.peek().map_or(exec.len(), |(index, _)| *index);
        characters.push((start, end, ch));
    }
    let mut tokens = Vec::new();
    let mut span: Option<(usize, usize)> = None;
    let mut value = String::new();
    let mut quote = None;
    let mut escaped = false;
    for (start, end, ch) in characters {
        if ch.is_ascii_whitespace() && quote.is_none() && !escaped {
            if let Some((begin, stop)) = span.take() {
                tokens.push(Token {
                    raw: &exec[begin..stop],
                    value: Cow::Owned(std::mem::take(&mut value)),
                });
            }
            continue;
        }
        span = Some((span.map_or(start, |(begin, _)| begin), end));
        if escaped {
            if quote == Some('"') && !matches!(ch, '"' | '`' | '$' | '\\') {
                value.push('\\');
            }
            value.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '"' | '\'') {
            quote = Some(ch);
        } else {
            value.push(ch);
        }
    }
    if quote.is_some() || escaped {
        return None;
    }
    if let Some((begin, stop)) = span {
        tokens.push(Token {
            raw: &exec[begin..stop],
            value: Cow::Owned(value),
        });
    }
    Some(tokens)
}

pub(super) fn managed(text: &str) -> bool {
    text.lines().any(|line| line.trim() == TAG)
}

/// `text` with accessibility turned on for every command that runs `program`, or
/// for every command when `program` is `None`.
fn override_text(text: &str, program: Option<&str>, tag: bool) -> String {
    let mut result = String::new();
    if tag && !managed(text) {
        result.push_str(if text.contains("\r\n") {
            "# gram\r\n"
        } else {
            "# gram\n"
        });
    }
    for (section, line, ending) in sections(text) {
        let trimmed = line.trim();
        if section == ENTRY
            && value_for(trimmed, "DBusActivatable")
                .is_some_and(|value| value.eq_ignore_ascii_case("true"))
        {
            result.push_str("DBusActivatable=false");
        } else if (section == ENTRY || section.starts_with("[Desktop Action "))
            && let Some(exec) = value_for(trimmed, "Exec").and_then(Exec::parse)
            && program.is_none_or(|program| exec.program() == program)
            && !exec.ready()
        {
            result.push_str(&line[..line.len() - line.trim_start().len()]);
            result.push_str("Exec=");
            result.push_str(&exec.enabled());
        } else {
            result.push_str(line);
        }
        result.push_str(ending);
    }
    result
}

/// Each line with the section it is in and its ending.
fn sections(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut section = "";
    split_keep(text).into_iter().map(move |(line, ending)| {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
        }
        (section, line, ending)
    })
}

/// The key of a line gram can edit.
fn edited_key(section: &str, line: &str) -> Option<&'static str> {
    let line = line.trim();
    if value_for(line, "Exec").is_some() {
        Some("Exec")
    } else if section == ENTRY && value_for(line, "DBusActivatable").is_some() {
        Some("DBusActivatable")
    } else {
        None
    }
}

/// One line gram changed: where it is, and its text before and after.
#[derive(Debug, Serialize, Deserialize)]
struct Edit {
    section: String,
    key: String,
    before: String,
    after: String,
}

/// What gram changed in one launcher. Reset reverses this and nothing else.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Edits {
    /// Gram added the `# gram` line.
    tag: bool,
    lines: Vec<Edit>,
}

impl Edits {
    /// The record for writing `next` over `current`. `earlier` holds gram's previous
    /// edits to this file, so a repair still remembers what was there without them.
    pub fn record(current: &str, next: &str, earlier: Option<&Self>) -> Self {
        let base = earlier.map_or_else(|| current.to_owned(), |edits| edits.reverse(current));
        let mut before = HashMap::new();
        for (section, line, _) in sections(&base) {
            if let Some(key) = edited_key(section, line) {
                before.insert((section, key), line);
            }
        }
        let lines = sections(next)
            .filter_map(|(section, line, _)| {
                let key = edited_key(section, line)?;
                let old = before.get(&(section, key)).filter(|old| **old != line)?;
                Some(Edit {
                    section: section.to_owned(),
                    key: key.to_owned(),
                    before: (*old).to_owned(),
                    after: line.to_owned(),
                })
            })
            .collect();
        Self {
            tag: earlier.is_some_and(|edits| edits.tag) || !managed(current),
            lines,
        }
    }

    /// Versions of gram without a record changed commands found in `original`.
    pub fn legacy(original: &str) -> Self {
        Self::record(original, &override_text(original, None, true), None)
    }

    /// `current` with these edits taken out. Lines that changed since keep their changes.
    pub fn reverse(&self, current: &str) -> String {
        let mut tag = self.tag;
        let mut result = String::new();
        for (section, line, ending) in sections(current) {
            if tag && line.trim() == TAG {
                tag = false;
                continue;
            }
            let edit = edited_key(section, line).and_then(|key| {
                self.lines
                    .iter()
                    .find(|edit| edit.section == section && edit.key == key)
            });
            match edit.and_then(|edit| edit.reverse(line)) {
                Some(reversed) => result.push_str(&reversed),
                None => result.push_str(line),
            }
            result.push_str(ending);
        }
        result
    }
}

impl Edit {
    fn reverse(&self, line: &str) -> Option<String> {
        if line == self.after {
            return Some(self.before.clone());
        }
        let current = value_for(line.trim(), &self.key)?;
        if self.key != "Exec" {
            let written = value_for(self.after.trim(), &self.key)?;
            return (current == written).then(|| self.before.clone());
        }
        let before = value_for(self.before.trim(), "Exec").and_then(Exec::parse)?;
        let after = value_for(self.after.trim(), "Exec").and_then(Exec::parse)?;
        let command = value_for(line.trim(), "Exec")
            .and_then(Exec::parse)?
            .without_edit(&before, &after)?;
        let indent = &line[..line.len() - line.trim_start().len()];
        Some(format!("{indent}Exec={command}"))
    }
}

/// Whether `current` is what an earlier gram generated from the `system` launcher:
/// it differs only by the tag and gram's additions.
pub(super) fn generated_from(current: &str, system: &str) -> bool {
    // Earlier versions rewrote spacing between arguments.
    let normal = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| line.trim() != TAG)
            .map(
                |line| match value_for(line.trim(), "Exec").and_then(Exec::parse) {
                    Some(exec) => Exec::command(exec.env.as_ref(), &exec.assignments, &exec.args),
                    None => line.to_owned(),
                },
            )
            .collect()
    };
    managed(current)
        && has_launch_flags(current)
        && normal(current) != normal(system)
        && normal(&Edits::legacy(system).reverse(current)) == normal(system)
}
