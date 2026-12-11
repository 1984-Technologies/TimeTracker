use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use subtle::ConstantTimeEq;
use tokio::sync::watch;

const TOKEN_FILE_NAME: &str = ".timetracker_browser_token";

fn token_path() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("TIMETRACKER_STATE_DIR") {
        return Ok(PathBuf::from(path).join("browser-token"));
    }
    #[cfg(target_os = "windows")]
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        return Ok(PathBuf::from(dir).join("TimeTracker").join("browser-token"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(home).join(TOKEN_FILE_NAME));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Cannot determine a private directory for browser pairing",
    ))
}

pub fn generate_pairing_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn valid_token(token: &str) -> bool {
    URL_SAFE_NO_PAD
        .decode(token)
        .is_ok_and(|bytes| bytes.len() == 32 && URL_SAFE_NO_PAD.encode(bytes) == token)
}

fn check_regular_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_file() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Browser token must be a regular file",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn read_token(path: &Path) -> io::Result<Option<String>> {
    check_regular_file(path)?;
    #[cfg(unix)]
    if path.exists() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    match fs::read_to_string(path) {
        Ok(content) if valid_token(content.trim()) => Ok(Some(content.trim().to_owned())),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid browser token file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_token(path: &Path, token: &str, replace: bool) -> io::Result<()> {
    check_regular_file(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing token directory"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".browser-token-{}", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temporary)?;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        if replace {
            fs::rename(&temporary, path)?;
        } else {
            // Publish without overwriting a token created by a concurrent client.
            fs::hard_link(&temporary, path)?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(temporary);
    result
}

pub struct PairingTokenStore {
    path: PathBuf,
    token: watch::Sender<String>,
    write_lock: Mutex<()>,
}

impl PairingTokenStore {
    pub fn load() -> io::Result<Self> {
        Self::load_at(token_path()?)
    }
    pub fn load_at(path: PathBuf) -> io::Result<Self> {
        let token = match read_token(&path)? {
            Some(token) => token,
            None => {
                let token = generate_pairing_token();
                match write_token(&path, &token, false) {
                    Ok(()) => token,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        read_token(&path)?.ok_or(error)?
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        let (token, _) = watch::channel(token);
        Ok(Self {
            path,
            token,
            write_lock: Mutex::new(()),
        })
    }
    pub fn current(&self) -> String {
        self.token.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<String> {
        self.token.subscribe()
    }
    pub fn regenerate(&self) -> io::Result<String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| io::Error::other("Browser token store unavailable"))?;
        let token = generate_pairing_token();
        write_token(&self.path, &token, true)?;
        self.token.send_replace(token.clone());
        Ok(token)
    }
}

pub fn get_or_create_token() -> io::Result<String> {
    Ok(PairingTokenStore::load()?.current())
}
pub fn verify_token(expected: &str, actual: &str) -> bool {
    valid_token(expected) && expected.as_bytes().ct_eq(actual.as_bytes()).into()
}

#[cfg(test)]
mod tests;
