//! Re-export index / binary policy from [`crate::filter`].

pub use crate::filter::{
    MAX_INDEX_FILE_BYTES, SKIP_DIRS, is_indexable_rel_path, is_scannable_rel_path, looks_binary,
    path_has_skipped_dir,
};
