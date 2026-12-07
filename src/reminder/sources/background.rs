use crate::reminder::engine::{BackgroundFacts, SpineReminderView};
use crate::reminder::kinds::{BackgroundBody, ChildCountsBody, Reminder, ReminderKind, RunningBash};

pub(crate) fn background(
    view: &SpineReminderView,
    facts: &BackgroundFacts,
    bash_exit_covers_running: bool,
) -> Option<Reminder> {
    if view.compacted_head.is_none() {
        return None;
    }
    let has_missing_bash = !bash_exit_covers_running
        && facts
            .running_bash
            .iter()
            .any(|job| !view.visible_bash_job_ids.contains(&job.job_id));
    let running_bash: Vec<RunningBash> = if has_missing_bash {
        facts.running_bash.clone()
    } else {
        Vec::new()
    };
    let include_children = !view
        .kinds_after_compacted
        .contains(&ReminderKind::Background)
        && (facts.children_running > 0 || facts.children_idle > 0);
    if running_bash.is_empty() && !include_children {
        return None;
    }
    let (children_running, children_idle) = if include_children {
        (facts.children_running, facts.children_idle)
    } else {
        (0, 0)
    };
    let text = render(&running_bash, children_running, children_idle);
    Some(Reminder::Background(BackgroundBody {
        running_bash,
        children: ChildCountsBody {
            running: children_running,
            idle: children_idle,
        },
        text,
    }))
}

fn render(running_bash: &[RunningBash], children_running: usize, children_idle: usize) -> String {
    let mut parts = Vec::new();
    if !running_bash.is_empty() {
        let mut lines = vec![format!("Running bash: {}", running_bash.len())];
        for job in running_bash {
            lines.push(format!(
                "- {}  {}  ({})",
                job.job_id, job.command, job.output_file
            ));
        }
        parts.push(lines.join("\n"));
    }
    let total = children_running + children_idle;
    if total > 0 {
        parts.push(format!(
            "Children: {total} ({children_running} running, {children_idle} idle)"
        ));
    }
    parts.join("\n\n")
}
