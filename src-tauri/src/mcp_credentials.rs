use crate::settings::{McpServerConfig, Transport};
use sha2::{Digest, Sha256};

const UNAVAILABLE: &str = "Could not open the system credential store. Unlock it and try again.";
const MISSING: &str = "Access token unavailable. Open Sources and enter a new token.";

pub fn endpoint(config: &McpServerConfig) -> Result<reqwest::Url, String> {
    let Transport::Http { url } = &config.transport else {
        return Err("Access tokens require an HTTP server.".into());
    };
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| "Check the MCP server URL.")?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(
            "Use an HTTPS server URL without credentials, query parameters or fragments.".into(),
        );
    }
    Ok(parsed)
}

// A copied reference must never authorize an edited destination or a different source.
fn account(config: &McpServerConfig) -> Result<String, String> {
    let id = config.credential_id.as_deref().ok_or(MISSING)?;
    let id = uuid::Uuid::parse_str(id).map_err(|_| MISSING)?;
    let binding =
        serde_json::to_vec(&(id, &config.id, endpoint(config)?.as_str())).map_err(|_| MISSING)?;
    Ok(format!("{:x}", Sha256::digest(binding)))
}

pub fn header(token: &str) -> Result<reqwest::header::HeaderValue, String> {
    let bad = "Paste only the access token, without the Bearer prefix or spaces.";
    if token.is_empty()
        || token.len() > 1280
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
    {
        return Err(bad.into());
    }
    let mut value =
        reqwest::header::HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| bad)?;
    value.set_sensitive(true);
    Ok(value)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn entry(config: &McpServerConfig) -> Result<keyring::Entry, String> {
    keyring::Entry::new("com.plugable.chat.mcp", &account(config)?).map_err(|_| UNAVAILABLE.into())
}

pub fn read(config: &McpServerConfig) -> Result<Option<String>, String> {
    if config.credential_id.is_none() {
        return Ok(None);
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    return entry(config)?
        .get_password()
        .map(Some)
        .map_err(|_| MISSING.into());
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err(UNAVAILABLE.into())
}

pub fn save(config: &McpServerConfig, token: &str) -> Result<(), String> {
    header(token)?;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    return entry(config)?
        .set_password(token)
        .map_err(|_| UNAVAILABLE.into());
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        account(config)?;
        Err("Token storage is unavailable on Linux preview.".into())
    }
}

pub fn forget(config: &McpServerConfig) {
    if config.credential_id.is_none() {
        return;
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if entry(config)
        .and_then(|e| e.delete_credential().map_err(|_| UNAVAILABLE.to_owned()))
        .is_err()
    {
        eprintln!("Could not remove the old MCP credential from the system store.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    #[ignore = "Uses the native credential store with a disposable fixture entry"]
    fn native_credential_round_trip() {
        let mut config = McpServerConfig::new(uuid::Uuid::new_v4().to_string(), "Fixture".into());
        config.transport = Transport::Http {
            url: "https://example.test/mcp".into(),
        };
        config.credential_id = Some(uuid::Uuid::new_v4().to_string());
        let token = uuid::Uuid::new_v4().to_string();
        save(&config, &token).unwrap();
        let recovered = read(&config);
        forget(&config);
        assert!(matches!(recovered, Ok(Some(value)) if value == token));
        assert!(!serde_json::to_string(&config).unwrap().contains(&token));
        assert!(matches!(
            entry(&config).unwrap().get_password(),
            Err(keyring::Error::NoEntry)
        ));
    }

    #[test]
    fn token_is_scoped_to_one_source_and_endpoint() {
        let mut config = McpServerConfig::new("one".into(), "Sample".into());
        assert_eq!(read(&config).unwrap(), None);
        config.credential_id = Some(uuid::Uuid::new_v4().to_string());
        config.transport = Transport::Http {
            url: "https://example.test/mcp".into(),
        };
        let original = account(&config).unwrap();
        config.id = "two".into();
        assert_ne!(account(&config).unwrap(), original);
        config.id = "one".into();
        config.transport = Transport::Http {
            url: "https://example.test/other".into(),
        };
        assert_ne!(account(&config).unwrap(), original);
        for bad in [
            "http://example.test",
            "https://name@example.test",
            "https://example.test/?secret",
            "https://example.test/#s",
        ] {
            config.transport = Transport::Http { url: bad.into() };
            assert!(account(&config).is_err());
        }
        assert!(header("test-123").unwrap().is_sensitive());
        for bad in ["", "Bearer test", "one\r\ntwo", "one two"] {
            assert!(header(bad).is_err());
        }
    }
}
