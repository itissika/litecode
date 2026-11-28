//! Hidden subcommand: `litecode embed-worker` — broker-side embedding child.

pub fn run() -> anyhow::Result<()> {
    crate::engines::embed_service::run_embed_worker_loop()?;
    std::process::exit(0);
}
