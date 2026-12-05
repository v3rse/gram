//! Discover and edit Electron launchers without starting the app.

use std::{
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
        override_text(&self.source, &self.program, false) == self.source
    }

    pub fn override_text(&self) -> String {
        override_text(&self.source, &self.program, true)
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
            .is_some_and(|exec| exec.assignments.contains(&ENABLED) || exec.args.contains(&FLAG))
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

struct Exec<'a> {
    env: Option<&'a str>,
    assignments: Vec<&'a str>,
    args: Vec<&'a str>,
}

impl<'a> Exec<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let tokens = split_tokens(line)?;
        let mut args = tokens.into_iter().peekable();
        let env = args.next_if(|item| matches!(*item, "env" | "/usr/bin/env" | "/bin/env"));
        let mut assignments = Vec::new();
        if env.is_some() {
            while let Some(assignment) = args.next_if(|arg| {
                arg.split_once('=').is_some_and(|(key, _)| {
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                })
            }) {
                assignments.push(assignment);
            }
        }
        let args: Vec<_> = args.collect();
        let program = args.first()?;
        if program.starts_with(['-', '%']) {
            return None;
        }
        Some(Self {
            env,
            assignments,
            args,
        })
    }

    fn program(&self) -> String {
        let arg = self.args[0];
        let mut out = String::new();
        let mut chars = arg.trim_matches('"').chars();
        while let Some(ch) = chars.next() {
            if ch == '\\'
                && let Some(escaped) = chars.next()
            {
                out.push(escaped);
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn boundary(&self) -> usize {
        self.args
            .iter()
            .skip(1)
            .position(|arg| *arg == "--" || arg.starts_with('%'))
            .map_or(self.args.len(), |index| index + 1)
    }

    fn ready(&self) -> bool {
        self.assignments
            .iter()
            .rfind(|item| item.starts_with(ENV_KEY))
            .copied()
            == Some(ENABLED)
            && self.args[1..self.boundary()].contains(&FLAG)
    }

    fn command(&self, env: Option<&str>, assignments: Vec<&str>, args: Vec<&str>) -> String {
        env.into_iter()
            .chain(assignments)
            .chain(args)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn enabled(&self) -> String {
        let mut assignments = self.assignments.clone();
        assignments.retain(|assignment| !assignment.starts_with(ENV_KEY));
        assignments.insert(0, ENABLED);
        let mut args = self.args.clone();
        if !args[1..self.boundary()].contains(&FLAG) {
            args.retain(|arg| *arg != FLAG);
            args.insert(
                args.iter()
                    .skip(1)
                    .position(|arg| *arg == "--" || arg.starts_with('%'))
                    .map_or(args.len(), |index| index + 1),
                FLAG,
            );
        }
        self.command(self.env.or(Some("env")), assignments, args)
    }

    fn restored(&self, original: &Self) -> String {
        let mut assignments = self.assignments.clone();
        if !original.assignments.contains(&ENABLED) {
            assignments.retain(|item| *item != ENABLED);
            if !assignments.iter().any(|item| item.starts_with(ENV_KEY)) {
                assignments.extend(
                    original
                        .assignments
                        .iter()
                        .copied()
                        .filter(|item| item.starts_with(ENV_KEY)),
                );
            }
        }
        let mut args = self.args.clone();
        if !original.args[1..original.boundary()].contains(&FLAG) {
            args.retain(|item| *item != FLAG);
        }
        let env = if original.env.is_none() && assignments.is_empty() {
            None
        } else {
            self.env
        };
        self.command(env, assignments, args)
    }

    /// This command without the variable and flag gram adds.
    fn without_additions(&self) -> String {
        self.restored(&Self {
            env: None,
            assignments: Vec::new(),
            args: vec![self.args[0]],
        })
    }
}

fn split_tokens(exec: &str) -> Option<Vec<&str>> {
    let mut tokens = Vec::new();
    let mut start = None;
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in exec.char_indices() {
        if ch.is_ascii_whitespace() && !quoted && !escaped {
            if let Some(begin) = start.take() {
                tokens.push(&exec[begin..index]);
            }
            continue;
        }
        start.get_or_insert(index);
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        }
    }
    if quoted || escaped {
        return None;
    }
    if let Some(start) = start {
        tokens.push(&exec[start..]);
    }
    Some(tokens)
}

pub(super) fn managed(text: &str) -> bool {
    text.lines().any(|line| line.trim() == TAG)
}

fn override_text(text: &str, program: &str, tag: bool) -> String {
    let mut result = String::new();
    let mut section = "";
    if tag && !managed(text) {
        result.push_str(if text.contains("\r\n") {
            "# gram\r\n"
        } else {
            "# gram\n"
        });
    }
    for (line, ending) in split_keep(text) {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
        }
        if section == ENTRY
            && value_for(trimmed, "DBusActivatable")
                .is_some_and(|value| value.eq_ignore_ascii_case("true"))
        {
            result.push_str("DBusActivatable=false");
        } else if (section == ENTRY || section.starts_with("[Desktop Action "))
            && let Some(exec) = value_for(trimmed, "Exec").and_then(Exec::parse)
            && exec.program() == program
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

pub(super) fn patched_original(original: &str) -> Option<String> {
    let properties = properties(original);
    let program = Exec::parse(properties.get("Exec")?)?.program();
    Some(override_text(original, &program, true))
}

/// Unwind gram's changes by section while keeping unrelated lines and later edits.
/// An app updater can change the program or add an action after gram saved the
/// original, so neither has to match it.
pub(super) fn restore(current: &str, original: &str) -> String {
    let mut section = "";
    let mut original_lines = HashMap::new();
    for line in original.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
        } else if value_for(trimmed, "Exec").is_some() {
            original_lines.insert((section, "Exec"), line);
        } else if section == ENTRY && value_for(trimmed, "DBusActivatable").is_some() {
            original_lines.insert((section, "DBusActivatable"), line);
        }
    }
    let mut result = String::new();
    section = "";
    for (line, ending) in split_keep(current) {
        let trimmed = line.trim();
        if trimmed == TAG {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
        }
        if let Some(original_line) = original_lines.get(&(section, "Exec"))
            && line != *original_line
            && let Some(before) = value_for(original_line, "Exec").and_then(Exec::parse)
            && let Some(after) = value_for(trimmed, "Exec").and_then(Exec::parse)
            && !before.ready()
            && (after.assignments.contains(&ENABLED) || after.args.contains(&FLAG))
        {
            if after.command(after.env, after.assignments.clone(), after.args.clone())
                == before.enabled()
            {
                result.push_str(original_line);
            } else {
                result.push_str(&line[..line.len() - line.trim_start().len()]);
                result.push_str("Exec=");
                result.push_str(&after.restored(&before));
            }
        } else if managed(current)
            && !original_lines.contains_key(&(section, "Exec"))
            && (section == ENTRY || section.starts_with("[Desktop Action "))
            && let Some(added) = value_for(trimmed, "Exec").and_then(Exec::parse)
            && added.ready()
        {
            // An action that appeared later has no saved line. Repair gave it both additions.
            result.push_str(&line[..line.len() - line.trim_start().len()]);
            result.push_str("Exec=");
            result.push_str(&added.without_additions());
        } else if section == ENTRY
            && value_for(trimmed, "DBusActivatable") == Some("false")
            && let Some(original_line) = original_lines.get(&(section, "DBusActivatable"))
        {
            result.push_str(original_line);
        } else {
            result.push_str(line);
        }
        result.push_str(ending);
    }
    result
}
