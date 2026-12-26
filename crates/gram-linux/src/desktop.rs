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

use super::{FLAG, split_keep};

const ENTRY: &str = "[Desktop Entry]";
const ENABLED: &str = "ACCESSIBILITY_ENABLED=1";
const ENV_KEY: &str = "ACCESSIBILITY_ENABLED=";
const TAG: &str = "# gram";

/// The launchers the second released writer edited. The first edited only Slack.
const RELEASED_LAUNCHERS: [&str; 9] = [
    "slack.desktop",
    "discord.desktop",
    "t3code.desktop",
    "com.t3tools.T3Code.desktop",
    "obsidian.desktop",
    "cursor.desktop",
    "cursor-url-handler.desktop",
    "notion-app.desktop",
    "notion-app-enhanced.desktop",
];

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

    /// This launcher as its file reads now.
    pub fn reload(&self, inspector: &Path) -> Option<Self> {
        Self::from_file(self.id.clone(), self.path.clone(), inspector)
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

/// Recognize known launchers, including wrappers without Electron resources
/// next to the executable.
fn known_launcher(id: &str, program: &str) -> bool {
    matches!(
        (id, program),
        ("slack.desktop", "slack")
            | ("discord.desktop", "discord" | "Discord")
            | ("grok-bot.desktop", "grok-bot")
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

/// `DBusActivatable` in the main entry, when it is set.
pub(super) fn dbus_activatable(text: &str) -> Option<bool> {
    properties(text)
        .get("DBusActivatable")
        .map(|value| value.eq_ignore_ascii_case("true"))
}

/// Whether `current` may still hold something gram wrote over `original`.
pub(super) fn carries_settings(current: &str, original: Option<&str>) -> bool {
    has_launch_flags(current)
        || (dbus_activatable(current) == Some(false)
            && original.is_none_or(|text| dbus_activatable(text) == Some(true)))
}

/// What released versions of gram, which kept no copy of their output, would have
/// written for this launcher. `original` is the user's own launcher when `user_file`,
/// and otherwise the system one. Empty when no released version would have written.
pub(super) fn legacy_overrides(
    id: &str,
    original: &str,
    user_file: bool,
    system_exists: bool,
) -> Vec<String> {
    // A user launcher that already looked done was skipped by both.
    if user_file && looked_done(original) {
        return Vec::new();
    }
    // The first release edited only an installed Slack, and split at any space.
    let first: Option<Splitter> = (id == "slack.desktop" && system_exists)
        .then_some(|exec| exec.split_whitespace().collect());
    let second: Option<Splitter> = (RELEASED_LAUNCHERS.contains(&id) && needed_override(original))
        .then_some(legacy_tokens as Splitter);
    [first, second]
        .into_iter()
        .flatten()
        .filter_map(|split| legacy_override(original, split))
        .collect()
}

// The functions below repeat the released writers byte for byte. Do not tidy them.
fn looked_done(text: &str) -> bool {
    text.lines().any(|line| line.trim_end().ends_with(TAG))
        && text.contains(ENABLED)
        && text.contains(FLAG)
}

fn needed_override(source: &str) -> bool {
    if source
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("Hidden=true"))
    {
        return false;
    }
    let mut execs = source
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("Exec="))
        .peekable();
    execs.peek().is_some() && execs.all(|exec| !exec.contains("omarchy-launch-webapp"))
}

type Splitter = fn(&str) -> Vec<&str>;

// The functions below repeat the released writers byte for byte. Do not tidy them.
fn legacy_override(source: &str, split: Splitter) -> Option<String> {
    let mut found = false;
    let mut lines: Vec<String> = source
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let Some(exec) = trimmed.strip_prefix("Exec=") else {
                return line.to_owned();
            };
            found = true;
            let next = legacy_exec(&split(exec.trim()));
            format!("{}Exec={next}", &line[..line.len() - trimmed.len()])
        })
        .collect();
    if !found {
        return None;
    }
    if !lines.iter().any(|line| line.trim() == TAG) {
        lines.insert(0, TAG.to_owned());
    }
    Some(lines.join("\n") + "\n")
}

fn legacy_exec(parts: &[&str]) -> String {
    let mut index = 0;
    let mut assigned = Vec::new();
    if parts.first() == Some(&"env") {
        index = 1;
        while index < parts.len() && parts[index].contains('=') && !parts[index].starts_with('%') {
            assigned.push(parts[index]);
            index += 1;
        }
    }
    let mut command: Vec<&str> = parts[index..].to_vec();
    if !assigned.iter().any(|item| item.starts_with(ENV_KEY)) {
        assigned.insert(0, ENABLED);
    }
    if !command.contains(&FLAG) {
        let at = command
            .iter()
            .position(|item| item.starts_with('%'))
            .unwrap_or(command.len());
        command.insert(at, FLAG);
    }
    let mut out = String::from("env");
    for item in assigned.into_iter().chain(command) {
        out.push(' ');
        out.push_str(item);
    }
    out
}

fn legacy_tokens(exec: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = exec.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut in_quotes = false;
        while i < bytes.len() {
            if bytes[i] == b'\\' && in_quotes && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_quotes = !in_quotes;
                i += 1;
                continue;
            }
            if !in_quotes && bytes[i].is_ascii_whitespace() {
                break;
            }
            i += 1;
        }
        tokens.push(&exec[start..i]);
    }
    tokens
}
