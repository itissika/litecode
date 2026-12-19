//! Canonical absolute path normalization (Windows verbatim strip + drive case).

use std::io;
use std::path::{Path, PathBuf};

pub fn strip_verbatim(path: impl AsRef<Path>) -> PathBuf {
    let p = path.as_ref();
    let s = p.to_string_lossy();
    let stripped = if let Some(rest) = s.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix("UNC\\") {
            format!(r"\\{unc}")
        } else {
            rest.to_string()
        }
    } else {
        s.into_owned()
    };
    uppercase_drive(PathBuf::from(stripped))
}

fn uppercase_drive(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let mut out = String::with_capacity(s.len());
        out.push((b[0] as char).to_ascii_uppercase());
        out.push_str(&s[1..]);
        return PathBuf::from(out);
    }
    path
}

fn make_absolute(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

pub fn canon_abs(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let absolute = make_absolute(path.as_ref())?;
    let canon = absolute.canonicalize()?;
    Ok(strip_verbatim(canon))
}

pub fn os_probe_abs(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    canon_abs(path)
}

pub fn canon_abs_lossy(path: impl AsRef<Path>) -> PathBuf {
    let absolute = make_absolute(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf());
    match absolute.canonicalize() {
        Ok(canon) => strip_verbatim(canon),
        Err(_) => strip_verbatim(absolute),
    }
}

pub fn is_under(path: &Path, ancestor: &Path) -> bool {
    let path = canon_abs_lossy(path);
    let ancestor = canon_abs_lossy(ancestor);
    #[cfg(windows)]
    {
        let path = path.to_string_lossy().to_ascii_lowercase();
        let ancestor = ancestor.to_string_lossy().to_ascii_lowercase();
        Path::new(&path).starts_with(Path::new(&ancestor))
    }
    #[cfg(not(windows))]
    {
        path.starts_with(&ancestor)
    }
}

/// Pure string-prefix relative path under `root`, `/`-separated (no symlink resolution).
pub fn cheap_rel_under(root: &Path, path: &Path) -> Option<String> {
    let root_norm = strip_verbatim(root).to_string_lossy().replace('\\', "/");
    let root_trimmed = root_norm.trim_end_matches('/');
    let path_norm = strip_verbatim(path).to_string_lossy().replace('\\', "/");

    #[cfg(windows)]
    let matches_root = {
        let rl = root_trimmed.to_ascii_lowercase();
        let pl = path_norm.to_ascii_lowercase();
        pl == rl || pl.starts_with(&format!("{rl}/"))
    };
    #[cfg(not(windows))]
    let matches_root = path_norm == root_trimmed || path_norm.starts_with(&format!("{root_trimmed}/"));

    if !matches_root {
        return None;
    }
    let rest = &path_norm[root_trimmed.len()..];
    Some(rest.trim_start_matches('/').to_string())
}
