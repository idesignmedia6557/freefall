//! `open "name"` on Linux: an installed app (its desktop entry), an http(s)
//! link or an existing folder. Never a command line: the name only selects
//! a desktop entry, which `gtk-launch` (or `gio launch`) starts the way the
//! app launcher would, and links and folders go to `xdg-open`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// One installed app, from its `.desktop` file.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The desktop id without `.desktop` (`google-chrome`), as gtk-launch takes it.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub generic: Option<String>,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
}

/// Open `name`. `Ok` names how it was opened (`observed.via`).
pub fn open(name: &str) -> Result<&'static str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("bad_command: open needs a name".into());
    }
    if is_link(name) {
        spawn("xdg-open", &[name])?;
        return Ok("xdg-open");
    }
    if let Some(dir) = folder(name) {
        spawn("xdg-open", &[dir.to_string_lossy().as_ref()])?;
        return Ok("xdg-open");
    }
    let entries = installed();
    let entry = best(&entries, name).ok_or("open_not_found")?;
    if spawn("gtk-launch", &[entry.id.as_str()]).is_ok() {
        return Ok("gtk-launch");
    }
    spawn("gio", &["launch", entry.path.to_string_lossy().as_ref()])?;
    Ok("gio-launch")
}

fn is_link(s: &str) -> bool {
    (s.starts_with("https://") || s.starts_with("http://")) && !s.chars().any(char::is_whitespace)
}

/// An existing folder: an absolute path or one under the home folder (`~/x`).
fn folder(s: &str) -> Option<PathBuf> {
    let path = if let Some(rest) = s.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME")?).join(rest)
    } else if s == "~" {
        PathBuf::from(std::env::var_os("HOME")?)
    } else if s.starts_with('/') {
        PathBuf::from(s)
    } else {
        return None;
    };
    path.is_dir().then_some(path)
}

/// Start a program detached from this one, without a shell and without
/// Freefall's own variables.
fn spawn(program: &str, args: &[&str]) -> Result<(), String> {
    let mut c = Command::new(program);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FREEFALL_") {
            c.env_remove(k);
        }
    }
    let mut child = c.spawn().map_err(|e| format!("cannot run {program}: {e}"))?;
    // gtk-launch and xdg-open hand over and exit: wait in the background so
    // they leave no zombie, and report a launcher that failed at once.
    std::thread::sleep(std::time::Duration::from_millis(150));
    match child.try_wait() {
        Ok(Some(status)) if !status.success() => Err(format!("{program} failed ({status})")),
        _ => {
            std::thread::spawn(move || child.wait());
            Ok(())
        }
    }
}

/// The application folders, most specific first (XDG base directories).
fn app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    match std::env::var_os("XDG_DATA_HOME") {
        Some(d) if !d.is_empty() => dirs.push(PathBuf::from(d)),
        _ => {
            if let Some(h) = std::env::var_os("HOME") {
                dirs.push(PathBuf::from(h).join(".local/share"));
            }
        }
    }
    let data = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(data.split(':').filter(|d| d.starts_with('/')).map(PathBuf::from));
    dirs.into_iter().map(|d| d.join("applications")).collect()
}

/// Installed, visible apps. An id found in an earlier folder hides later ones.
pub fn installed() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for dir in app_dirs() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        let mut files: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            if path.extension().is_none_or(|x| x != "desktop") {
                continue;
            }
            let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            if out.iter().any(|e| e.id == id) {
                continue;
            }
            if let Some(entry) = std::fs::read_to_string(&path).ok().and_then(|t| parse(&id, &path, &t)) {
                out.push(entry);
            }
        }
    }
    out
}

/// The `[Desktop Entry]` group of a visible application, or None.
pub fn parse(id: &str, path: &Path, text: &str) -> Option<Entry> {
    let mut in_main = false;
    let (mut name, mut generic, mut kind) = (None, None, None);
    let (mut keywords, mut categories) = (Vec::new(), Vec::new());
    let mut hidden = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let list = |v: &str| {
            v.split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        };
        match k {
            "Name" => name = Some(v.to_string()),
            "GenericName" => generic = Some(v.to_string()),
            "Type" => kind = Some(v.to_string()),
            "Keywords" => keywords = list(v),
            "Categories" => categories = list(v),
            "NoDisplay" | "Hidden" if v.eq_ignore_ascii_case("true") => hidden = true,
            _ => {}
        }
    }
    if hidden || kind.as_deref() != Some("Application") {
        return None;
    }
    Some(Entry {
        id: id.to_string(),
        path: path.to_path_buf(),
        name: name?,
        generic,
        keywords,
        categories,
    })
}

fn norm(s: &str) -> String {
    let s = s.trim().to_lowercase();
    let s = ["the ", "an ", "a "]
        .iter()
        .fold(s.as_str(), |s, a| s.strip_prefix(a).unwrap_or(s));
    let s = s.strip_suffix(" app").unwrap_or(s);
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How well `entry` answers `want` (0: not at all).
fn score(entry: &Entry, want: &str) -> u32 {
    let name = norm(&entry.name);
    let id = norm(&entry.id);
    let generic = entry.generic.as_deref().map(norm).unwrap_or_default();
    let id_last = id.rsplit(' ').next().unwrap_or(&id).to_string();
    if name == want || id == want || id_last == want {
        return 100;
    }
    if generic == want {
        return 80;
    }
    // "files" for "File Manager", "terminal" for "Terminal Emulator".
    let stem = want.trim_end_matches('s');
    if !stem.is_empty() && (generic.split(' ').any(|w| w.trim_end_matches('s') == stem)) {
        return 60;
    }
    if name.starts_with(want) || name.split(' ').any(|w| w == want) {
        return 50;
    }
    let has = |list: &[String]| list.iter().any(|k| norm(k).trim_end_matches('s') == stem);
    if has(&entry.keywords) {
        return 40;
    }
    if want == "terminal" && entry.categories.iter().any(|c| c == "TerminalEmulator") {
        return 40;
    }
    if want.len() >= 4 && name.contains(want) {
        return 20;
    }
    0
}

/// The entry that best answers `name`; ties go to the earlier (more specific) one.
pub fn best<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    let want = norm(name);
    if want.is_empty() {
        return None;
    }
    let mut found: Option<(&Entry, u32)> = None;
    for e in entries {
        let s = score(e, &want);
        if s > 0 && found.is_none_or(|(_, b)| s > b) {
            found = Some((e, s));
        }
    }
    found.map(|(e, _)| e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, text: &str) -> Entry {
        parse(id, Path::new("/x.desktop"), text).unwrap()
    }

    fn apps() -> Vec<Entry> {
        vec![
            entry(
                "google-chrome",
                "[Desktop Entry]\nType=Application\nName=Google Chrome\nGenericName=Web Browser\nCategories=Network;WebBrowser;\n[Desktop Action new]\nName=New Window\n",
            ),
            entry(
                "org.omarchy.Folio",
                "[Desktop Entry]\nType=Application\nName=Folio\nGenericName=File Manager\nKeywords=files;folders;\n",
            ),
            entry(
                "foot",
                "[Desktop Entry]\nType=Application\nName=Foot\nGenericName=Terminal\nCategories=System;TerminalEmulator;\n",
            ),
        ]
    }

    #[test]
    fn names_pick_the_app_the_launcher_would() {
        let a = apps();
        let pick = |n: &str| best(&a, n).map(|e| e.id.clone());
        assert_eq!(pick("Google Chrome").as_deref(), Some("google-chrome"));
        assert_eq!(pick("chrome").as_deref(), Some("google-chrome"));
        assert_eq!(pick("the Files app").as_deref(), Some("org.omarchy.Folio"));
        assert_eq!(pick("Folio").as_deref(), Some("org.omarchy.Folio"));
        assert_eq!(pick("a terminal").as_deref(), Some("foot"));
        assert_eq!(pick("terminal").as_deref(), Some("foot"));
        assert_eq!(pick("web browser").as_deref(), Some("google-chrome"));
        assert_eq!(pick("Photoshop"), None);
        assert_eq!(pick(""), None);
    }

    /// On a real desktop: `cargo test -p freefall-linux -- --ignored picks_on_this`.
    /// Shows what the launcher would start; starts nothing.
    #[test]
    #[ignore]
    fn picks_on_this_desktop() {
        let all = installed();
        for name in [
            "Google Chrome",
            "Files",
            "the Files app",
            "terminal",
            "a terminal",
            "web browser",
            "Firefox",
        ] {
            eprintln!("{name:?} -> {:?}", best(&all, name).map(|e| (&e.id, &e.name)));
        }
        assert!(!all.is_empty());
    }

    #[test]
    fn hidden_entries_actions_and_non_apps_are_left_out() {
        let p = Path::new("/x.desktop");
        assert!(parse("a", p, "[Desktop Entry]\nType=Application\nName=A\nNoDisplay=true\n").is_none());
        assert!(parse("l", p, "[Desktop Entry]\nType=Link\nName=L\n").is_none());
        let e = parse(
            "c",
            p,
            "[Desktop Entry]\nType=Application\nName=Real\n[Desktop Action x]\nName=Other\n",
        )
        .unwrap();
        assert_eq!(e.name, "Real");
    }

    #[test]
    fn links_and_folders_are_told_apart_from_names() {
        assert!(is_link("https://www.google.com/search?q=tiling"));
        assert!(!is_link("https://bad link"));
        assert!(!is_link("javascript:alert(1)"));
        assert!(!is_link("file:///etc/passwd"));
        assert_eq!(folder("/"), Some(PathBuf::from("/")));
        assert_eq!(folder("relative/path"), None);
        assert_eq!(folder("/no/such/folder/here"), None);
    }
}
