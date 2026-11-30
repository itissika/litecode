use crate::reminder::kinds::{BashExitBody, BashExitEntry, Reminder, RunningBash};

pub(crate) fn bash_exit(exits: &[BashExitEntry], running: &[RunningBash]) -> Option<Reminder> {
    if exits.is_empty() {
        return None;
    }
    let mut inner = String::new();
    for notice in exits {
        if notice.killed {
            inner.push_str(&format!(
                "The user stopped background bash {} (Kill).\nexit_code: {}\noutput_file: {}\ncommand: {}\n",
                notice.job_id, notice.exit_code, notice.output_file, notice.command
            ));
        } else {
            inner.push_str(&format!(
                "Background bash {} exited with code {}.\noutput_file: {}\ncommand: {}\n",
                notice.job_id, notice.exit_code, notice.output_file, notice.command
            ));
        }
    }
    inner.push_str(&running_list(running));
    Some(Reminder::BashExit(BashExitBody {
        exits: exits.to_vec(),
        running: running.to_vec(),
        text: inner.trim_end().to_string(),
    }))
}

fn running_list(jobs: &[RunningBash]) -> String {
    if jobs.is_empty() {
        return String::new();
    }
    let mut out = format!("running: {}\n", jobs.len());
    for job in jobs {
        out.push_str(&format!(
            "- {}  {}  ({})\n",
            job.job_id, job.command, job.output_file
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_exit() -> BashExitEntry {
        BashExitEntry {
            job_id: "job-1".into(),
            command: "echo hi".into(),
            exit_code: 0,
            output_file: ".litecode/run/job-1.log".into(),
            killed: false,
        }
    }

    #[test]
    fn omits_running_count_when_no_jobs_running() {
        let Some(Reminder::BashExit(body)) = bash_exit(&[sample_exit()], &[]) else {
            panic!("expected BashExit");
        };
        assert!(!body.text.contains("running:"));
    }

    #[test]
    fn lists_running_jobs_when_non_empty() {
        let running = vec![RunningBash {
            job_id: "job-2".into(),
            command: "sleep 60".into(),
            output_file: ".litecode/run/job-2.log".into(),
        }];
        let Some(Reminder::BashExit(body)) = bash_exit(&[sample_exit()], &running) else {
            panic!("expected BashExit");
        };
        assert!(body.text.contains("running: 1\n- job-2  sleep 60  (.litecode/run/job-2.log)"));
    }
}
