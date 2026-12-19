//! "Ask Claude Code": open Claude Code (Anthropic's own app) in a terminal.
//! It runs on the user's Claude plan and drives Freefall through Freefall's
//! MCP tools; Freefall itself never signs in to Claude.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where Claude Code's launcher is usually installed, besides PATH (an app
/// started from the desktop may not have the shell's PATH).
const EXTRA_DIRS: [&str; 4] = [
    ".local/bin",
    ".claude/local",
    ".local/state/omarchy/agent-accounts/bin",
    ".npm-global/bin",
];

/// The `claude` program: on PATH, else in a usual install place under `home`.
pub fn find(path: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    let on_path = path
        .into_iter()
        .flat_map(|p| p.split(':'))
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    let extra = home.into_iter().flat_map(|h| EXTRA_DIRS.iter().map(move |d| h.join(d)));
    on_path
        .chain(extra)
        .chain(std::iter::once(PathBuf::from("/usr/local/bin")))
        .map(|d| d.join("claude"))
        .find(|p| is_program(p))
}

fn is_program(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The first message Claude Code gets: the user's request, to be done with
/// Freefall's tools. None when the box was empty.
pub fn first_message(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| format!("Use the freefall tools to do this on my screen: {text}"))
}

/// Claude Code's arguments: the request first (the tool list after it takes
/// every word that follows), then Freefall's tools, allowed without asking.
pub fn claude_args(text: &str) -> Vec<String> {
    let mut args: Vec<String> = first_message(text).into_iter().collect();
    args.extend(["--allowedTools".to_string(), "mcp__freefall".to_string()]);
    args
}

/// How to run `program args` in a new terminal window, for the terminals
/// this knows (`terminal` is a program name or path).
pub fn in_terminal(terminal: &str, program: &Path, args: &[String]) -> Vec<String> {
    let name = Path::new(terminal)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(terminal);
    let mut cmd = vec![terminal.to_string()];
    match name {
        "gnome-terminal" | "kgx" => cmd.push("--".into()),
        "alacritty" | "ghostty" | "konsole" | "xterm" | "wezterm" => cmd.push("-e".into()),
        _ => {} // xdg-terminal-exec, foot, kitty: the command follows
    }
    cmd.push(program.display().to_string());
    cmd.extend(args.iter().cloned());
    cmd
}

/// A terminal to open: xdg-terminal-exec (the desktop's choice), else a
/// known one on PATH.
fn terminal(path: Option<&str>) -> Option<String> {
    let dirs: Vec<PathBuf> = path.into_iter().flat_map(|p| p.split(':')).map(PathBuf::from).collect();
    [
        "xdg-terminal-exec",
        "foot",
        "kitty",
        "alacritty",
        "ghostty",
        "gnome-terminal",
        "konsole",
        "xterm",
    ]
    .into_iter()
    .find(|t| dirs.iter().any(|d| is_program(&d.join(t))))
    .map(str::to_string)
}

/// Open Claude Code in a terminal, with `text` as its first message.
pub fn open(text: &str) -> Result<(), String> {
    let path = std::env::var("PATH").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let claude = find(path.as_deref(), home.as_deref())
        .ok_or("Claude Code is not installed. Install it from claude.com/claude-code, then sign in with /login.")?;
    let term = terminal(path.as_deref()).ok_or("No terminal found to open Claude Code in.")?;
    let args = claude_args(text);
    let cmd = in_terminal(&term, &claude, &args);
    let mut c = Command::new(&cmd[0]);
    c.args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(h) = &home {
        c.current_dir(h);
    }
    // Claude Code then uses the Claude plan it is signed in with, not a key
    // this app was started with.
    for k in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
        c.env_remove(k);
    }
    let mut child = c.spawn().map_err(|e| format!("cannot open a terminal ({term}): {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_claude_on_path_or_where_it_is_usually_installed() {
        let dir = std::env::temp_dir().join(format!("ff-claude-{}", std::process::id()));
        let bin = dir.join(".local/state/omarchy/agent-accounts/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("claude");
        std::fs::write(&program, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find(Some("/nonexistent"), Some(&dir)), Some(program.clone()));
        assert_eq!(find(Some(bin.to_str().unwrap()), None), Some(program));
        assert_eq!(find(Some("/nonexistent"), Some(Path::new("/nonexistent"))), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_request_becomes_the_first_message_in_the_right_terminal_form() {
        assert_eq!(first_message("  "), None);
        assert_eq!(
            first_message(" open Files ").as_deref(),
            Some("Use the freefall tools to do this on my screen: open Files")
        );
        assert_eq!(claude_args(""), ["--allowedTools", "mcp__freefall"]);
        assert_eq!(
            claude_args("open Files"),
            [
                "Use the freefall tools to do this on my screen: open Files",
                "--allowedTools",
                "mcp__freefall"
            ]
        );
        let claude = Path::new("/bin/claude");
        let msg = vec!["hi; rm -rf ~".to_string()];
        assert_eq!(
            in_terminal("xdg-terminal-exec", claude, &msg),
            ["xdg-terminal-exec", "/bin/claude", "hi; rm -rf ~"]
        );
        assert_eq!(
            in_terminal("/usr/bin/alacritty", claude, &[]),
            ["/usr/bin/alacritty", "-e", "/bin/claude"]
        );
        assert_eq!(
            in_terminal("gnome-terminal", claude, &[]),
            ["gnome-terminal", "--", "/bin/claude"]
        );
    }
}
