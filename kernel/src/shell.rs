//! # shell.rs
//!
//! The interactive command shell ("vibesh").
//!
//! The shell keeps the current working directory and hostname, tokenizes input
//! (respecting double quotes and backslash escapes), expands `$VAR` style
//! variables and dispatches to [`crate::commands::execute`]. It also installs
//! the tab-completion hook used by the terminal's line editor.

use spin::Mutex;

use crate::alloc::format;
use crate::alloc::string::{String, ToString};
use crate::alloc::vec::Vec;
use crate::commands;

/// The current working directory.
static CWD: Mutex<String> = Mutex::new(String::new());
/// The machine's hostname.
static HOSTNAME: Mutex<String> = Mutex::new(String::new());

/// Initializes the shell state.
pub fn init() {
    *CWD.lock() = String::from("/");
    *HOSTNAME.lock() = String::from("vibecoded");
}

/// Returns the current working directory.
pub fn cwd() -> String {
    CWD.lock().clone()
}

/// Sets the current working directory (normalized to an absolute path).
pub fn set_cwd(path: &str) {
    *CWD.lock() = normalize(path);
}

/// Returns the hostname.
pub fn hostname() -> String {
    HOSTNAME.lock().clone()
}

/// Sets the hostname.
pub fn set_hostname(name: &str) {
    *HOSTNAME.lock() = name.to_string();
}

/// Normalizes a path to an absolute, canonical form.
fn normalize(path: &str) -> String {
    let mut components: Vec<String> = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop();
            }
            component => components.push(component.to_string()),
        }
    }
    if components.is_empty() {
        String::from("/")
    } else {
        let mut out = String::from("/");
        out.push_str(&components.join("/"));
        out
    }
}

/// The main shell loop. Never returns.
pub fn run() -> ! {
    loop {
        // Give background processes a chance to run between commands.
        crate::scheduler::run_pending();

        let cwd = cwd();
        let hostname = hostname();
        let prompt = format!("user@{hostname}:{cwd}# ");

        match crate::terminal::read_line(&prompt) {
            Some(line) => {
                let tokens = tokenize(&line);
                if let Some(first) = tokens.first() {
                    let args = tokens;
                    if !commands::execute(&args, &cwd) {
                        commands::shutdown();
                    }
                }
            }
            None => {
                // Ctrl+C: cancel the line and continue.
                crate::kprintln!();
            }
        }
    }
}

/// Splits a command line into arguments, honoring double quotes and `\`
/// escapes.
pub fn tokenize(line: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '"' => in_quotes = !in_quotes,
            '\\' if !in_quotes => {
                if let Some(&next) = chars.peek() {
                    current.push(next);
                    chars.next();
                }
            }
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    tokens.push(current.clone());
                    current.clear();
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Tab-completion hook: completes command names, or file/directory names when
/// the word contains a `/`.
fn complete_word(word: &str) -> Vec<String> {
    let mut matches = Vec::new();
    if word.contains('/') {
        // File completion: split off the directory part.
        let (dir_part, base) = match word.rfind('/') {
            Some(i) => (&word[..=i], &word[i + 1..]),
            None => ("/", word),
        };
        let dir = if dir_part.is_empty() { "/" } else { dir_part };
        if let Ok(entries) = crate::filesystem::list(dir) {
            for meta in entries {
                if meta.name.starts_with(base) {
                    let mut full = String::new();
                    full.push_str(dir);
                    full.push_str(&meta.name);
                    if meta.kind == crate::filesystem::EntryKind::Directory {
                        full.push('/');
                    }
                    matches.push(full);
                }
            }
        }
    } else {
        for spec in commands::COMMANDS {
            if spec.name.starts_with(word) {
                matches.push(spec.name.to_string());
            }
        }
    }
    matches
}

/// Registers the shell's completion hook with the terminal.
pub fn install_completion() {
    crate::terminal::set_completion(complete_word);
}
