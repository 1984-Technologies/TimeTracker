use std::{
    net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Weak},
    time::Duration,
};

use reqwest::{Client, Url, redirect::Policy};
use sha2::{Digest, Sha256};
use tokio::{fs, io::AsyncWriteExt, process::Command, sync::Mutex};
use uuid::Uuid;

use crate::{
    ClientError,
    embedding::{MODEL, TabEmbedder},
    identity::state_directory,
};

const MODEL_FILE: &str = "embeddinggemma-2-Q8_0.gguf";
const MODEL_BASE: &str = "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/";
const MODEL_SHA: &str = "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135";
const RELEASE: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b13171/";
const RUNTIME_DIR: &str = "llama-b13171";

#[derive(Default)]
pub(crate) struct ManagedEmbeddings {
    running: Mutex<Weak<TabEmbedder>>,
}

impl ManagedEmbeddings {
    pub fn active_for_desktop(&self) -> Option<Arc<TabEmbedder>> {
        self.running
            .try_lock()
            .ok()?
            .upgrade()
            .filter(|model| model.desktop_enabled())
    }

    pub async fn start(&self) -> Result<Arc<TabEmbedder>, ClientError> {
        let mut running = self.running.lock().await;
        if let Some(active) = running.upgrade() {
            return Ok(active);
        }
        if let Some(value) = std::env::var_os("TIMETRACKER_EMBEDDINGS_URL") {
            let mut endpoint = Url::parse(value.to_str().ok_or("Invalid embedding URL")?)?;
            let loopback = endpoint.host_str().is_some_and(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            });
            if !loopback
                || endpoint.scheme() != "http"
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.path() != "/"
                || endpoint.query().is_some()
                || endpoint.fragment().is_some()
            {
                return Err("TIMETRACKER_EMBEDDINGS_URL must be a loopback HTTP origin".into());
            }
            endpoint.set_path("/v1/embeddings");
            let active = Arc::new(TabEmbedder {
                client: inference_client()?,
                endpoint,
                key: None,
                browser_sessions: Default::default(),
                slots: tokio::sync::Semaphore::new(4),
                _process: None,
            });
            *running = Arc::downgrade(&active);
            return Ok(active);
        }
        let (asset, sha) = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => (
                "ubuntu-x64.tar.gz",
                "9dfd06783e12d2d03db426fa77497f380acea847b8b3ce1c24b9d6b11b401e9b",
            ),
            ("linux", "aarch64") => (
                "ubuntu-arm64.tar.gz",
                "3e4742f96a224d3e28f5eddb9e35dbe69927e63f9abde50fd42231038c4e237d",
            ),
            ("macos", "aarch64") => (
                "macos-arm64.tar.gz",
                "2aabc6be47f7287c30c734c6af2118a765b8e1db17bde84af3a34c134561d84b",
            ),
            ("macos", "x86_64") => (
                "macos-x64.tar.gz",
                "bae9cd399cb4d676a85c736edbc7c0ef4e186a5be615efd0b8d17bdaaff04b86",
            ),
            ("windows", "x86_64") => (
                "win-cpu-x64.zip",
                "5d91f747a77f5418ba825ec7f6b7a51c31fdbada720a51ad6ba3c3982525fbef",
            ),
            ("windows", "aarch64") => (
                "win-cpu-arm64.zip",
                "ce9979d10ef19cda45ffcec16fe32ccb390ab25b3316ddf2ccf4246cbbd12c98",
            ),
            _ => return Err("Local embeddings are unavailable for this platform".into()),
        };
        let root = state_directory()?.join("embeddings");
        fs::create_dir_all(&root).await?;
        let client = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(45))
            .build()?;
        let model = root.join(MODEL_FILE);
        if !model.is_file() {
            download(
                &client,
                &format!("{MODEL_BASE}{MODEL_FILE}"),
                &model,
                MODEL_SHA,
                330_000_000,
            )
            .await?;
        }
        let runtime = root.join(RUNTIME_DIR);
        let executable = provision_runtime(&client, &runtime, asset, sha)
            .await?
            .canonicalize()?;

        let address = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
        let key = Uuid::new_v4().simple().to_string();
        let origin = Url::parse(&format!("http://{address}"))?;
        let mut process = Command::new(&executable)
            .current_dir(
                executable
                    .parent()
                    .ok_or("Missing inference runtime directory")?,
            )
            .arg("-m")
            .arg(model.canonicalize()?)
            .args([
                "--embeddings",
                "--alias",
                MODEL,
                "--host",
                "127.0.0.1",
                "--port",
                &address.port().to_string(),
                "--api-key",
                &key,
                "--ctx-size",
                "2048",
                "--batch-size",
                "2048",
                "--ubatch-size",
                "2048",
                "--parallel",
                "1",
                "--threads",
                "4",
                "--n-gpu-layers",
                "0",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let http = inference_client()?;
        let health = origin.join("health")?;
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                if process.try_wait()?.is_some() {
                    return Err("Local inference runtime failed to start".into());
                }
                if http
                    .get(health.clone())
                    .bearer_auth(&key)
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    return Ok::<_, ClientError>(());
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await??;
        let active = Arc::new(TabEmbedder {
            client: http,
            endpoint: origin.join("v1/embeddings")?,
            key: Some(key),
            browser_sessions: Default::default(),
            slots: tokio::sync::Semaphore::new(4),
            _process: Some(process),
        });
        *running = Arc::downgrade(&active);
        Ok(active)
    }
}

fn inference_client() -> Result<Client, ClientError> {
    Ok(Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(4))
        .build()?)
}

async fn provision_runtime(
    client: &Client,
    runtime: &Path,
    asset: &str,
    sha: &str,
) -> Result<PathBuf, ClientError> {
    if let Some(executable) = runtime_executable(runtime) {
        return Ok(executable);
    }
    let parent = runtime.parent().ok_or("Invalid runtime cache directory")?;
    let scratch = Scratch::new(parent)?;
    let archive = scratch.0.join(asset);
    download(
        client,
        &format!("{RELEASE}{RUNTIME_DIR}-bin-{asset}"),
        &archive,
        sha,
        60_000_000,
    )
    .await?;
    let extracted = scratch.0.join("runtime");
    fs::create_dir(&extracted).await?;
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&extracted)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await?;
    if !status.success() || runtime_executable(&extracted).is_none() {
        return Err("Could not unpack the verified inference runtime".into());
    }
    if fs::rename(&extracted, runtime).await.is_err() && runtime_executable(runtime).is_none() {
        return Err("Could not install the inference runtime".into());
    }
    runtime_executable(runtime).ok_or_else(|| "Inference runtime is missing".into())
}

fn runtime_executable(root: &Path) -> Option<PathBuf> {
    let name = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    for path in [
        root.join(&name),
        root.join("bin").join(&name),
        root.join(RUNTIME_DIR).join(&name),
    ] {
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

async fn download(
    client: &Client,
    url: &str,
    destination: &Path,
    expected_sha: &str,
    max_bytes: u64,
) -> Result<(), ClientError> {
    let scratch = Scratch::new(destination.parent().ok_or("Invalid cache directory")?)?;
    let partial = scratch.0.join("download");
    let mut file = fs::File::create(&partial).await?;
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut hasher = Sha256::new();
    let mut bytes = 0;
    while let Some(chunk) = response.chunk().await? {
        bytes += chunk.len() as u64;
        if bytes > max_bytes {
            return Err("Embedding download exceeds its maximum size".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
    }
    if format!("{:x}", hasher.finalize()) != expected_sha {
        return Err("Embedding download checksum did not match".into());
    }
    file.sync_all().await?;
    drop(file);
    if let Err(error) = fs::rename(&partial, destination).await {
        if !destination.is_file() {
            return Err(error.into());
        }
    }
    Ok(())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(root: &Path) -> Result<Self, ClientError> {
        let path = root.join(format!(".partial-{}", Uuid::new_v4()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "downloads the native runtime and model if the test cache is empty"]
    async fn managed_runtime_embeds_and_reuses_cached_model() {
        assert!(std::env::var_os("TIMETRACKER_STATE_DIR").is_some());
        assert!(std::env::var_os("TIMETRACKER_EMBEDDINGS_URL").is_none());
        let managed = ManagedEmbeddings::default();
        let first = managed.start().await.unwrap();
        let second = managed.start().await.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let input =
            "task: classification | query: Website: example.com\nPage title: Review design notes";
        let vector = first.embed(input).await.unwrap();
        assert_eq!(
            vector.len(),
            timetracker_model::EMBEDDING_GEMMA_2_DIMENSIONS
        );
        assert!(vector.iter().any(|&value| value != 0));
        let stopped = Arc::downgrade(&first);
        drop(first);
        drop(second);
        assert!(stopped.upgrade().is_none());
        let restarted = managed.start().await.unwrap();
        assert_eq!(restarted.embed(input).await.unwrap(), vector);
    }
}
