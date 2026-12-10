//! Litecode Absolute Path (LAP): canonicalized, verbatim-stripped, uppercase Windows drive.

use std::io;
use std::path::{Path, PathBuf};

/// Strip Windows `canonicalize` verbatim prefixes and normalize drive letter case.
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

/// Canonical absolute path in LAP form.
pub fn canon_abs(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    let absolute = make_absolute(path.as_ref())?;
    let canon = absolute.canonicalize()?;
    Ok(strip_verbatim(canon))
}

/// Probe an on-disk binary / model / install directory into LAP form.
pub fn os_probe_abs(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    canon_abs(path)
}

/// Best-effort LAP: canonicalize when possible, else strip-only on an absolute form.
pub fn canon_abs_lossy(path: impl AsRef<Path>) -> PathBuf {
    let absolute = make_absolute(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf());
    match absolute.canonicalize() {
        Ok(canon) => strip_verbatim(canon),
        Err(_) => strip_verbatim(absolute),
    }
}

fn make_absolute(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// True if `path` equals or is strictly inside `ancestor` after both are LAP.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_drive_and_unc() {
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\E:\litecode")),
            PathBuf::from(r"E:\litecode")
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\UNC\host\share\proj")),
            PathBuf::from(r"\\host\share\proj")
        );
        assert_eq!(
            strip_verbatim(Path::new("/home/proj")),
            PathBuf::from("/home/proj")
        );
    }

    #[test]
    fn strip_uppercases_drive_letter() {
        assert_eq!(
            strip_verbatim(Path::new(r"c:\litecode")),
            PathBuf::from(r"C:\litecode")
        );
    }
}
