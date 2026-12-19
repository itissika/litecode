pub fn run() -> anyhow::Result<()> {
    litecode_retrieval::code_search_ipc::server::run_worker_loop()?;
    std::process::exit(0);
}
