//! Kernel-side shell command read-only classification for SAFE permission mode.

const READONLY_COMMANDS: &[&str] = &[
    "ls", "dir", "cat", "head", "tail", "grep", "rg", "wc", "file", "stat", "pwd", "echo",
    "printf", "which", "where", "type", "printenv", "date", "whoami", "id", "uname", "df", "du",
    "free", "ps", "true", "false", "sleep",
];

const READONLY_PREFIXES: &[&str] = &[
    "git status",
    "git log",
    "git diff",
    "git show",
    "git rev-parse",
    "cargo check",
    "cargo test",
    "cargo clippy",
    "rustc --version",
    "node --version",
    "python --version",
    "python3 --version",
    "npm list",
    "pip list",
];

const READONLY_PIPE_SINKS: &[&str] = &["head", "tail", "less", "more", "wc", "sort", "uniq"];

const DESTRUCTIVE_COMMANDS: &[&str] = &[
    "rm", "rmdir", "del", "erase", "mv", "move", "chmod", "chown", "kill", "pkill", "killall",
    "taskkill", "dd", "mkfs", "format", "shutdown", "reboot",
];

const FIND_MUTATING_FLAGS: &[&str] = &[
    "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls",
];

const GIT_BRANCH_READONLY_FLAGS: &[&str] = &[
    "-a",
    "--all",
    "-r",
    "--remotes",
    "-v",
    "-vv",
    "--verbose",
    "-l",
    "--list",
    "--show-current",
    "--merged",
    "--no-merged",
    "--contains",
    "--no-contains",
    "--sort",
    "--format",
];

const GIT_REMOTE_MUTATING_SUBCOMMANDS: &[&str] = &[
    "add",
    "remove",
    "rm",
    "set-url",
    "set-head",
    "set-branches",
    "rename",
    "prune",
    "update",
];

/// Returns true only when every pipe/chain segment is strictly read-only.
pub fn is_readonly_command(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    if contains_subshell_or_eval(trimmed) {
        return false;
    }
    let segments = split_shell_segments(trimmed);
    if segments.is_empty() {
        return false;
    }
    for (i, segment) in segments.iter().enumerate() {
        let seg = segment.trim();
        if seg.is_empty() || has_write_redirection(seg) {
            return false;
        }
        if is_readonly_segment(seg) {
            continue;
        }
        if i + 1 == segments.len() && is_readonly_pipe_sink(seg) {
            continue;
        }
        return false;
    }
    true
}

/// Returns true when the command invokes a clearly destructive command or pattern.
pub fn is_destructive_command(command: &str) -> bool {
    let trimmed = command.trim();
    for seg in split_shell_segments(trimmed) {
        let seg = seg.trim();
        if has_write_redirection(seg) {
            return true;
        }
        let lower = seg.to_ascii_lowercase();
        if lower.starts_with("git reset")
            || lower.starts_with("git clean")
            || lower.starts_with("git checkout --")
            || lower.starts_with("git push --force")
            || lower.starts_with("git push -f")
            || lower.starts_with("remove-item")
        {
            return true;
        }
        if let Some(first) = first_token(seg) {
            let cmd = first
                .trim_start_matches('\\')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(first)
                .to_ascii_lowercase();
            let base = cmd.strip_suffix(".exe").unwrap_or(&cmd);
            if DESTRUCTIVE_COMMANDS.contains(&base) {
                return true;
            }
            if base == "find" && find_has_mutating_flag(seg) {
                return true;
            }
        }
    }
    false
}

fn contains_subshell_or_eval(command: &str) -> bool {
    let trimmed = command.trim();
    trimmed.contains("$(")
        || trimmed.contains('`')
        || trimmed == "eval"
        || trimmed.starts_with("eval ")
}

fn split_shell_segments(command: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let bytes = command.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = bytes[i];
        match ch {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'|' | b';' if !in_single && !in_double => {
                segments.push(&command[start..i]);
                if ch == b'|' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    i += 1;
                }
                start = i + 1;
            }
            b'&' if !in_single && !in_double && i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                segments.push(&command[start..i]);
                i += 1;
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    segments.push(&command[start..]);
    segments
}

fn first_token(s: &str) -> Option<&str> {
    s.split_whitespace().next()
}

/// Detect any unquoted shell output redirection (`>`, `>>`, `2>`, `&>`, `echo x>f`),
/// allowing pure fd duplication (`2>&1`, `1>&2`, `>&2`).
fn has_write_redirection(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && !in_single && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'>' if !in_single && !in_double => {
                // Allow fd duplication like `>&1`, `2>&1`, `1>&2`, `>&-` (not `&>file`).
                let prev_is_amp = i > 0 && bytes[i - 1] == b'&';
                let next_is_fd_dup = !prev_is_amp
                    && i + 2 < bytes.len()
                    && bytes[i + 1] == b'&'
                    && (bytes[i + 2].is_ascii_digit() || bytes[i + 2] == b'-');
                if !next_is_fd_dup {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

fn find_has_mutating_flag(segment: &str) -> bool {
    segment
        .split_whitespace()
        .skip(1)
        .any(|tok| FIND_MUTATING_FLAGS.contains(&tok))
}

fn is_readonly_git_branch(segment: &str) -> bool {
    let args: Vec<&str> = segment.split_whitespace().skip(2).collect();
    if args.is_empty() {
        return true;
    }
    for arg in &args {
        if arg.starts_with("--sort=") || arg.starts_with("--format=") {
            continue;
        }
        if GIT_BRANCH_READONLY_FLAGS.contains(arg) {
            continue;
        }
        return false;
    }
    true
}

fn is_readonly_git_remote(segment: &str) -> bool {
    let args: Vec<&str> = segment.split_whitespace().skip(2).collect();
    if args.is_empty() {
        return true;
    }
    let first = args[0];
    if GIT_REMOTE_MUTATING_SUBCOMMANDS.contains(&first) {
        return false;
    }
    matches!(first, "-v" | "--verbose" | "show" | "get-url")
}

fn is_readonly_segment(segment: &str) -> bool {
    for prefix in READONLY_PREFIXES {
        if segment == *prefix || segment.starts_with(&format!("{prefix} ")) {
            return true;
        }
    }
    if segment == "git branch" || segment.starts_with("git branch ") {
        return is_readonly_git_branch(segment);
    }
    if segment == "git remote" || segment.starts_with("git remote ") {
        return is_readonly_git_remote(segment);
    }
    if segment == "env" {
        return true;
    }
    let Some(base) = first_token(segment) else {
        return false;
    };
    if base == "find" {
        return !find_has_mutating_flag(segment);
    }
    READONLY_COMMANDS.contains(&base)
}

fn is_readonly_pipe_sink(segment: &str) -> bool {
    let Some(base) = first_token(segment) else {
        return false;
    };
    READONLY_PIPE_SINKS.contains(&base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_readonly_and_destructive_commands() {
        assert!(is_readonly_command("echo hello"));
        assert!(is_readonly_command("echo hello 2>&1"));
        assert!(is_readonly_command("git status"));
        assert!(is_readonly_command("git branch"));
        assert!(is_readonly_command("git branch -a -v"));
        assert!(is_readonly_command("git remote -v"));
        assert!(is_readonly_command("find . -name '*.rs'"));
        assert!(is_readonly_command("ls -la | head -n 5"));
        assert!(is_readonly_command("echo 'a > b'"));

        assert!(!is_readonly_command("rm -rf foo"));
        assert!(!is_readonly_command("echo hi > out.txt"));
        assert!(!is_readonly_command("echo pwned>redir_should_not_exist.txt"));
        assert!(!is_readonly_command("echo pwned>>out.txt"));
        assert!(!is_readonly_command("echo hi &>out.txt"));
        assert!(!is_readonly_command("find . -name keep.txt -delete"));
        assert!(!is_readonly_command("find . -exec rm {} +"));
        assert!(!is_readonly_command("git branch -d feat"));
        assert!(!is_readonly_command("git branch -D feat"));
        assert!(!is_readonly_command("git branch new-branch"));
        assert!(!is_readonly_command("git remote add origin https://example.com"));
        assert!(!is_readonly_command("git remote rm origin"));
        assert!(!is_readonly_command("env rm foo"));

        assert!(is_destructive_command("rm -rf foo"));
        assert!(is_destructive_command("echo hi > out.txt"));
        assert!(is_destructive_command("echo pwned>out.txt"));
        assert!(is_destructive_command("find . -name keep.txt -delete"));
        assert!(is_destructive_command("git reset --hard"));
        assert!(!is_destructive_command("echo hello"));
    }
}
