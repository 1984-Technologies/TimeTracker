use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use std::fs;
use std::path::PathBuf;

const TOKEN_FILE_NAME: &str = ".timetracker_browser_token";

fn token_path() -> PathBuf {
    if let Ok(dir) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(dir).join(TOKEN_FILE_NAME)
    } else if let Ok(dir) = std::env::var("HOME") {
        PathBuf::from(dir).join(TOKEN_FILE_NAME)
    } else {
        std::env::temp_dir().join(TOKEN_FILE_NAME)
    }
}

pub fn generate_pairing_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn get_or_create_token() -> Result<String, std::io::Error> {
    let path = token_path();
    if let Ok(content) = fs::read_to_string(&path) {
        let trimmed = content.trim();
        if trimmed.len() == 43 {
            return Ok(trimmed.to_string());
        }
    }

    let new_token = generate_pairing_token();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&path, &new_token)?;
    Ok(new_token)
}

pub fn regenerate_token() -> Result<String, std::io::Error> {
    let new_token = generate_pairing_token();
    let path = token_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&path, &new_token)?;
    Ok(new_token)
}

pub fn verify_token(expected: &str, actual: &str) -> bool {
    !expected.is_empty() && expected == actual
}
