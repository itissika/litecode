//! LAP consumer gaps: walk relativize and tool roots.

use litecode::config::path::{canon_abs, strip_verbatim};
use litecode::workspace::rel_path_under;

#[test]
fn rel_path_under_accepts_raw_canonicalize_form() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("src").join("a.rs");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "fn x() {}\n").unwrap();

    let root = canon_abs(dir.path()).unwrap();
    let raw_file = file.canonicalize().unwrap();
    assert_eq!(
        rel_path_under(&root, &raw_file).as_deref(),
        Some("src/a.rs"),
        "raw canonicalize path must relativize under LAP root"
    );
}

#[cfg(windows)]
#[test]
fn windows_verbatim_walk_path_relativizes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("b.txt");
    std::fs::write(&file, "x\n").unwrap();
    let root = canon_abs(dir.path()).unwrap();
    let raw = file.canonicalize().unwrap();
    assert!(
        raw.to_string_lossy().starts_with(r"\\?\"),
        "expected verbatim canonicalize, got {}",
        raw.display()
    );
    assert_eq!(rel_path_under(&root, &raw).as_deref(), Some("b.txt"));
    assert_eq!(
        rel_path_under(&root, &strip_verbatim(&raw)).as_deref(),
        Some("b.txt")
    );
}

#[test]
fn project_root_fallback_accepts_verbatim_under_lap_ws() {
    use litecode::lsp::project_root::project_root_for_file;

    let dir = tempfile::tempdir().unwrap();
    let root = canon_abs(dir.path()).unwrap();
    // No Cargo.toml — force workspace fallback for rust-analyzer.
    let file = root.join("orphan.rs");
    std::fs::write(&file, "fn x() {}\n").unwrap();
    let raw = file.canonicalize().unwrap();
    let resolved = project_root_for_file(&raw, "rust-analyzer", Some(&root)).expect("fallback");
    assert_eq!(resolved, root);
}
