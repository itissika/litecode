pub fn run() -> anyhow::Result<()> {
    litecode_retrieval::embed_service::run_embed_worker_loop()?;
    std::process::exit(0);
}
