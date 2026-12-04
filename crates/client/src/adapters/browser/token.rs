use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use keyring::Entry;
use rand::{RngCore, rngs::OsRng};
use subtle::ConstantTimeEq;

const SERVICE_NAME: &str = "timetracker";
const TOKEN_KEY: &str = "browser_pairing_token";

pub fn generate_browser_token() -> Result<String, rand::Error> {
    let mut bytes = [0u8; 32];
    OsRng.try_fill_bytes(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn get_or_create_token() -> Result<String, String> {
    let entry = Entry::new(SERVICE_NAME, TOKEN_KEY).map_err(|e| e.to_string())?;
    match entry.get_password() {
        Ok(t) => Ok(t),
        Err(_) => {
            let token = generate_browser_token().map_err(|e| e.to_string())?;
            entry.set_password(&token).map_err(|e| e.to_string())?;
            Ok(token)
        }
    }
}

pub fn regenerate_token() -> Result<String, String> {
    let entry = Entry::new(SERVICE_NAME, TOKEN_KEY).map_err(|e| e.to_string())?;
    let token = generate_browser_token().map_err(|e| e.to_string())?;
    entry.set_password(&token).map_err(|e| e.to_string())?;
    Ok(token)
}

pub fn verify_token(expected: &str, provided: &str) -> bool {
    let exp_bytes = match URL_SAFE_NO_PAD.decode(expected) {
        Ok(b) if b.len() == 32 => b,
        _ => return false,
    };
    let prov_bytes = match URL_SAFE_NO_PAD.decode(provided) {
        Ok(b) if b.len() == 32 => b,
        _ => return false,
    };
    exp_bytes.ct_eq(&prov_bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_token_generation_format() {
        let token = generate_browser_token().unwrap();
        assert_eq!(
            token.len(),
            43,
            "Base64URL 32 bytes without padding must be 43 chars"
        );
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&token)
            .unwrap();
        assert_eq!(decoded.len(), 32);
    }

    #[test]
    fn test_verify_token() {
        let token = generate_browser_token().unwrap();
        assert!(verify_token(&token, &token));
        assert!(!verify_token(
            &token,
            "invalid_token_string_with_32_bytes_length_bad!__"
        ));
        assert!(!verify_token(&token, "short"));
    }
}
