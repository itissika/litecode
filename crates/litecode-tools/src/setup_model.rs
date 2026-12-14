use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const DEFAULT_RELEASE_BASE: &str =
    "https://github.com/itissika/litecode/releases/latest/download";
const MANIFEST_NAME: &str = "litecode-components.json";

#[derive(Deserialize)]
struct Manifest {
    components: Vec<ComponentEntry>,
}

#[derive(Deserialize)]
struct ComponentEntry {
    id: String,
    url: String,
    sha256: String,
    size: u64,
}

pub async fn run_setup_model(base_url: Option<String>, target_dir: Option<PathBuf>) -> Result<()> {
    let status = litecode_retrieval::probe_embedding_model();
    if target_dir.is_none() && status.ready {
        eprintln!("Embedding model is already installed at {}", status.model_dir);
        return Ok(());
    }

    let base = base_url
        .or_else(|| std::env::var("LITECODE_COMPONENTS_BASE").ok())
        .unwrap_or_else(|| DEFAULT_RELEASE_BASE.to_string());
    let base = base.trim_end_matches('/');
    let manifest_url = format!("{base}/{MANIFEST_NAME}");
    eprintln!("Fetching component manifest from {manifest_url} ...");

    let client = reqwest::Client::builder()
        .user_agent(concat!("litecode-tools/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let manifest: Manifest = client
        .get(&manifest_url)
        .send()
        .await
        .with_context(|| format!("failed to fetch {manifest_url}"))?
        .error_for_status()?
        .json()
        .await?;

    let entry = manifest
        .components
        .into_iter()
        .find(|c| c.id == "embed-model" || c.id == "embedding-model" || c.id.contains("embed"))
        .ok_or_else(|| anyhow::anyhow!("embedding model component not found in manifest"))?;

    let dest_root = target_dir.unwrap_or_else(|| {
        PathBuf::from(&status.model_dir)
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&status.model_dir))
    });
    std::fs::create_dir_all(&dest_root)?;

    let download_url = if entry.url.starts_with("http://") || entry.url.starts_with("https://") {
        entry.url.clone()
    } else {
        format!("{base}/{}", entry.url.trim_start_matches('/'))
    };
    eprintln!("Downloading {} ({} bytes) ...", download_url, entry.size);

    let tmp_path = dest_root.join(".embed-model-download.tar.gz.tmp");
    let resp = client.get(&download_url).send().await?.error_for_status()?;
    let mut stream = resp.bytes_stream();
    let mut file = std::fs::File::create(&tmp_path)?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        file.write_all(&bytes)?;
        hasher.update(&bytes);
        written += bytes.len() as u64;
    }
    file.sync_all()?;
    drop(file);

    if entry.size > 0 && written != entry.size {
        let _ = std::fs::remove_file(&tmp_path);
        bail!("size mismatch: expected {} bytes, got {}", entry.size, written);
    }
    let actual_sha = format!("{:x}", hasher.finalize());
    if !entry.sha256.is_empty() && !actual_sha.eq_ignore_ascii_case(&entry.sha256) {
        let _ = std::fs::remove_file(&tmp_path);
        bail!(
            "sha256 mismatch: expected {}, got {}",
            entry.sha256,
            actual_sha
        );
    }

    eprintln!("Extracting verified archive into {} ...", dest_root.display());
    let tar_gz = std::fs::File::open(&tmp_path)?;
    let gz = flate2::read::GzDecoder::new(tar_gz);
    let mut archive = tar::Archive::new(gz);
    archive.unpack(&dest_root)?;
    let _ = std::fs::remove_file(&tmp_path);

    let verify = litecode_retrieval::probe_embedding_model();
    if !verify.ready {
        eprintln!(
            "Archive unpacked under {}, verify model files at {}",
            dest_root.display(),
            verify.model_dir
        );
    } else {
        eprintln!("Embedding model ready at {}", verify.model_dir);
        let cancel = tokio_util::sync::CancellationToken::new();
        let _ = crate::daemon::SharedEngineClient::reconcile_global_if_running(&cancel).await;
    }
    Ok(())
}
