//! Shared read/plan/write path for `edit` and `apply_edits`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::join_all;

use crate::tool::outcome::Diagnostic;
use crate::tool::trait_::ToolExecutionContext;
use crate::tools::edit::matcher;
use crate::tools::edit::planner::{self, EditSpec, PlanFail};
use crate::tools::edit::result::EditResult;
use crate::workspace::text_codec;

pub(crate) struct EditEngine {
    pub ide: Option<Arc<crate::ide_base::IdeBaseHandle>>,
}

pub(crate) struct Cancelled;

pub(crate) struct WrittenFile {
    pub path: PathBuf,
    pub path_display: String,
    pub content: String,
    pub in_workspace: bool,
}

pub(crate) struct AppliedEdit {
    pub result: EditResult,
    pub written: Option<WrittenFile>,
}

impl EditEngine {
    pub(crate) fn new(ide: Option<Arc<crate::ide_base::IdeBaseHandle>>) -> Self {
        Self { ide }
    }

    /// Attempt one replacement on disk without waiting on LSP diagnostics.
    pub(crate) async fn apply_one_file(
        &self,
        execution: &ToolExecutionContext,
        raw_path: &str,
        spec: &EditSpec,
    ) -> Result<AppliedEdit, Cancelled> {
        let fail = |result: EditResult| AppliedEdit {
            result,
            written: None,
        };
        if crate::session::transcript_file::is_virtual_session_path(raw_path) {
            return Ok(fail(
                EditResult::failure(raw_path, crate::session::transcript_file::READ_ONLY_MSG)
                    .because("permission_denied"),
            ));
        }
        let path = match crate::workspace::resolve_agent(
            &execution.workspace_root,
            raw_path,
            execution.path_mode,
        ) {
            Ok(path) => path,
            Err(error) => {
                return Ok(fail(
                    EditResult::failure(raw_path, error.to_string()).because("invalid_input"),
                ));
            }
        };
        if execution.cancel.is_cancelled() {
            return Err(Cancelled);
        }
        let path_display = path.to_string_lossy().into_owned();
        let workspace_relative = self
            .ide
            .as_ref()
            .and_then(|ide| ide.workspace.sandbox().rel_path(&path).ok());
        let raw_bytes = match (&self.ide, &workspace_relative) {
            (Some(ide), Some(relative)) => match ide.workspace.read_file_bytes(relative) {
                Ok((_, bytes)) => bytes,
                Err(error) => {
                    let reason = if path.exists() { "io" } else { "not_found" };
                    return Ok(fail(
                        EditResult::failure(raw_path, format!("read {path_display}: {error}"))
                            .because(reason),
                    ));
                }
            },
            _ => match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) => {
                    let reason = if error.kind() == std::io::ErrorKind::NotFound {
                        "not_found"
                    } else {
                        "io"
                    };
                    return Ok(fail(
                        EditResult::failure(raw_path, format!("read {path_display}: {error}"))
                            .because(reason),
                    ));
                }
            },
        };
        let decoded = match text_codec::decode_utf8_bytes(&raw_bytes) {
            Ok(decoded) => decoded,
            Err(error) => {
                return Ok(fail(EditResult::failure(
                    raw_path,
                    text_codec::decode_error_for_path(error, &path_display),
                )));
            }
        };
        let content = decoded.text;
        let edited = match planner::plan_one(&content, spec, &execution.cancel) {
            Ok(edited) => edited,
            Err(PlanFail::Cancelled) => return Err(Cancelled),
            Err(PlanFail::EmptyFile) => {
                return Ok(fail(
                    EditResult::failure(raw_path, planner::EMPTY_FILE_MESSAGE).because("empty"),
                ));
            }
            Err(PlanFail::Reject(reason)) => {
                let code = match reason.code() {
                    "no_match" => "no_match",
                    "multiple_matches" => "ambiguous",
                    _ => "invalid_input",
                };
                let nearest = (reason.code() == "no_match")
                    .then(|| matcher::nearest_line_preview(&content, &spec.old_string))
                    .flatten();
                let mut detail = reason.message();
                if let Some((line, preview)) = nearest {
                    detail.push_str(&format!("; closest match is at line {line}: {preview}"));
                }
                return Ok(fail(EditResult::failure(raw_path, detail).because(code)));
            }
        };
        if execution.cancel.is_cancelled() {
            return Err(Cancelled);
        }
        if edited == content {
            return Ok(fail(
                EditResult::failure(raw_path, "replacement does not change the file")
                    .because("invalid_input"),
            ));
        }
        let to_write = text_codec::reattach_utf8_bom(decoded.has_bom, &edited);
        match (&self.ide, &workspace_relative) {
            (Some(ide), Some(relative)) => {
                if let Err(error) = ide.workspace.write_file(relative, &to_write) {
                    return Ok(fail(EditResult::failure(
                        raw_path,
                        format!("write {path_display}: {error}"),
                    )));
                }
            }
            _ => {
                if let Err(error) = crate::workspace::file_ops::atomic_write(&path, &to_write) {
                    return Ok(fail(EditResult::failure(
                        raw_path,
                        format!("write {path_display}: {error}"),
                    )));
                }
            }
        }
        let risk = crate::tools::file_path::path_risk(&execution.workspace_root, raw_path, &path);
        Ok(AppliedEdit {
            result: EditResult::success(raw_path).with_path_risk(risk),
            written: Some(WrittenFile {
                path,
                path_display,
                content: edited,
                in_workspace: workspace_relative.is_some(),
            }),
        })
    }

    /// Sync each unique touched file to LSP once and fetch error diagnostics concurrently.
    pub(crate) async fn sync_and_diagnose(
        &self,
        files: &[WrittenFile],
    ) -> HashMap<PathBuf, Option<Vec<Diagnostic>>> {
        if files.is_empty() {
            return HashMap::new();
        }
        if let Some(ide) = &self.ide {
            join_all(
                files
                    .iter()
                    .filter(|file| file.in_workspace)
                    .map(|file| ide.apply_document_if_ready(&file.path, &file.content)),
            )
            .await;
        }
        let engines = self.ide.as_ref().map(|ide| ide.engines.as_ref());
        let fetched = join_all(files.iter().map(|file| async move {
            let diagnostics = crate::tools::lsp_feedback::diagnostics_field(
                crate::tools::lsp_feedback::local_lsp_error_diagnostics(
                    engines,
                    &file.path_display,
                )
                .await,
            );
            (file.path.clone(), diagnostics)
        }))
        .await;
        fetched.into_iter().collect()
    }
}
