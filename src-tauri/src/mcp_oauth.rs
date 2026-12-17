//! OAuth for pre-registered public desktop clients. A browser grant is scoped to one reviewed source.
use crate::{
    actors::mcp_host_actor::{McpTool, McpToolRouterActor},
    mcp_credentials,
    settings::McpServerConfig,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{Client, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};
use uuid::Uuid;

const BAD: &str =
    "This server does not advertise compatible browser sign-in. Use an access token instead.";
const EXPIRED: &str = "Sign-in expired. Start again in Sources.";
const DENIED: &str = "Sign-in was cancelled or refused. Check your account and try again.";

struct Pending {
    id: String,
    source: String,
    endpoint: Url,
    token: String,
    created: Instant,
}

// No access token is returned through the webview, even between discovery and Save.
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

pub fn take(config: &McpServerConfig, id: &str) -> Result<String, String> {
    let url = mcp_credentials::endpoint(config)?;
    let mut guard = PENDING.lock().map_err(|_| EXPIRED)?;
    if !guard.as_ref().is_some_and(|p| {
        p.id == id
            && p.source == config.id
            && p.endpoint == url
            && p.created.elapsed() < Duration::from_secs(300)
    }) {
        return Err(EXPIRED.into());
    }
    Ok(guard.take().ok_or(EXPIRED)?.token)
}

fn client() -> Result<Client, String> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| BAD.into())
}

async fn document(request: reqwest::RequestBuilder) -> Result<Value, String> {
    let mut response = request
        .send()
        .await
        .map_err(|_| "Could not reach the sign-in service. Check your connection.")?;
    if !response.status().is_success() {
        return Err(BAD.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| BAD)? {
        if bytes.len() + chunk.len() > 65536 {
            return Err(BAD.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| BAD.into())
}

fn https(url: &str) -> Result<Url, String> {
    let url = Url::parse(url).map_err(|_| BAD)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(BAD.into());
    }
    Ok(url)
}

fn issuer_from(resource: &Url, doc: &Value) -> Result<Url, String> {
    let declared = https(doc["resource"].as_str().ok_or(BAD)?)?;
    if declared != *resource {
        return Err(BAD.into());
    }
    https(doc["authorization_servers"][0].as_str().ok_or(BAD)?)
}

#[tauri::command]
pub async fn discover_mcp_sign_in(config: McpServerConfig) -> Result<String, String> {
    let resource = mcp_credentials::endpoint(&config)?;
    let client = client()?;
    let origin = resource.origin().ascii_serialization();
    let root = format!("{origin}/.well-known/oauth-protected-resource");
    let path = resource.path().trim_end_matches('/');
    let doc = if path.is_empty() {
        document(client.get(&root)).await?
    } else {
        match document(client.get(format!("{root}{path}"))).await {
            Ok(doc) => doc,
            Err(_) => document(client.get(&root)).await?,
        }
    };
    Ok(issuer_from(&resource, &doc)?.to_string())
}

fn endpoints(issuer: &Url, doc: &Value) -> Result<(Url, Url), String> {
    if https(doc["issuer"].as_str().ok_or(BAD)?)? != *issuer
        || !doc["code_challenge_methods_supported"]
            .as_array()
            .is_some_and(|a| a.iter().any(|m| m == "S256"))
    {
        return Err(BAD.into());
    }
    let auth = https(doc["authorization_endpoint"].as_str().ok_or(BAD)?)?;
    let token = https(doc["token_endpoint"].as_str().ok_or(BAD)?)?;
    if auth.origin() != issuer.origin() || token.origin() != issuer.origin() {
        return Err(BAD.into());
    }
    Ok((auth, token))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn callback_code(request: &str, state: &str, issuer: &Url) -> Option<Result<String, String>> {
    let target = request
        .lines()
        .next()?
        .strip_prefix("GET /callback?")?
        .split_once(' ')?
        .0;
    let url = Url::parse(&format!("http://127.0.0.1/callback?{target}")).ok()?;
    let values = |key: &str| {
        url.query_pairs()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .collect::<Vec<_>>()
    };
    if values("state") != [state] {
        return None;
    }
    let iss = values("iss");
    if !iss.is_empty() && (iss.len() != 1 || https(&iss[0]).ok().as_ref() != Some(issuer)) {
        return Some(Err(DENIED.into()));
    }
    let code = values("code");
    Some(
        if values("error").is_empty() && code.len() == 1 && !code[0].is_empty() {
            Ok(code[0].clone())
        } else {
            Err(DENIED.into())
        },
    )
}

async fn callback(listener: TcpListener, state: &str, issuer: &Url) -> Result<String, String> {
    loop {
        let (mut socket, _) = listener.accept().await.map_err(|_| EXPIRED)?;
        let mut buf = [0u8; 8192];
        let mut size = 0;
        while size < buf.len() && !buf[..size].contains(&b'\n') {
            match timeout(Duration::from_secs(2), socket.read(&mut buf[size..])).await {
                Ok(Ok(n)) if n > 0 => size += n,
                _ => break,
            }
        }
        if !buf[..size].contains(&b'\n') {
            continue;
        }
        let line = std::str::from_utf8(&buf[..size]).unwrap_or("");
        let Some(code) = callback_code(line, state, issuer) else {
            continue;
        };
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nReturn to Plugable Chat to check sign-in.").await;
        return code;
    }
}

#[derive(serde::Serialize)]
pub struct Preview {
    id: String,
    tools: Vec<McpTool>,
}

#[tauri::command]
pub async fn sign_in_mcp(
    config: McpServerConfig,
    issuer: String,
    client_id: String,
) -> Result<Preview, String> {
    let resource = mcp_credentials::endpoint(&config)?;
    let issuer = https(&issuer)?;
    if client_id.trim().is_empty() || client_id.len() > 512 {
        return Err("Enter the registered desktop client ID.".into());
    }
    if discover_mcp_sign_in(config.clone()).await? != issuer.as_str() {
        return Err("The sign-in provider changed. Review the connection again.".into());
    }
    let client = client()?;
    let metadata = format!(
        "{}/.well-known/oauth-authorization-server{}",
        issuer.origin().ascii_serialization(),
        issuer.path().trim_end_matches('/')
    );
    let doc = document(client.get(metadata)).await?;
    let (mut auth, token_url) = endpoints(&issuer, &doc)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| "Cannot open a local sign-in window.")?;
    let redirect = format!(
        "http://{}/callback",
        listener.local_addr().map_err(|_| EXPIRED)?
    );
    let state = Uuid::new_v4().simple().to_string();
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    auth.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair("resource", resource.as_str())
        .append_pair("redirect_uri", &redirect)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge(&verifier))
        .append_pair("state", &state);
    tauri_plugin_opener::open_url(auth.as_str(), None::<&str>)
        .map_err(|_| "Could not open your default browser.")?;
    let code = timeout(
        Duration::from_secs(180),
        callback(listener, &state, &issuer),
    )
    .await
    .map_err(|_| EXPIRED)??;
    let grant = document(client.post(token_url).form(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("code", code.as_str()),
        ("redirect_uri", redirect.as_str()),
        ("resource", resource.as_str()),
        ("code_verifier", verifier.as_str()),
    ]))
    .await
    .map_err(|_| DENIED)?;
    if !grant["token_type"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("bearer"))
    {
        return Err("The provider did not return a bearer token.".into());
    }
    let token = grant["access_token"].as_str().ok_or(DENIED)?;
    let tools = McpToolRouterActor::test_token(config.clone(), token).await?;
    if tools.is_empty() {
        return Err("Signed in, but no tools are available. Check your account.".into());
    }
    let id = Uuid::new_v4().to_string();
    *PENDING.lock().map_err(|_| EXPIRED)? = Some(Pending {
        id: id.clone(),
        source: config.id,
        endpoint: resource,
        token: token.to_owned(),
        created: Instant::now(),
    });
    let expiry = id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(300)).await;
        if let Ok(mut guard) = PENDING.lock() {
            if guard.as_ref().is_some_and(|p| p.id == expiry) {
                guard.take();
            }
        }
    });
    Ok(Preview { id, tools })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn preview_grant_is_single_use_and_bound_to_the_reviewed_server() {
        use crate::settings::Transport;
        let mut config = McpServerConfig::new("sample".into(), "Library".into());
        let url = https("https://library.example.test/mcp").unwrap();
        config.transport = Transport::Http {
            url: url.to_string(),
        };
        *PENDING.lock().unwrap() = Some(Pending {
            source: config.id.clone(),
            endpoint: url,
            created: Instant::now(),
            id: "review".into(),
            token: "fixture".into(),
        });
        let mut changed = config.clone();
        changed.transport = Transport::Http {
            url: "https://different.example.test/mcp".into(),
        };
        assert!(take(&changed, "review").is_err());
        assert!(take(&config, "wrong").is_err());
        assert_eq!(take(&config, "review").unwrap(), "fixture");
        assert!(take(&config, "review").is_err());
    }

    #[test]
    fn oauth_requires_an_exact_resource_and_s256_on_the_reviewed_issuer() {
        let resource = https("https://example.test/mcp").unwrap();
        let issuer = https("https://id.example.test").unwrap();
        assert!(issuer_from(
            &resource,
            &json!({"resource":"https://other.test/mcp","authorization_servers":[issuer]})
        )
        .is_err());
        let mut doc = json!({"issuer":issuer, "authorization_endpoint":"https://id.example.test/start",
            "token_endpoint":"https://id.example.test/token","code_challenge_methods_supported":["plain"]});
        assert!(endpoints(&issuer, &doc).is_err());
        doc["code_challenge_methods_supported"] = json!(["S256"]);
        assert!(endpoints(&issuer, &doc).is_ok());
        doc["token_endpoint"] = json!("https://other.test/token");
        assert!(endpoints(&issuer, &doc).is_err());
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
    #[tokio::test]
    async fn browser_callback_ignores_wrong_state_and_rejects_duplicate_or_mismatched_issuers() {
        let issuer = https("https://id.example.test").unwrap();
        for q in ["iss=https://other.test", "code=two", "error=denied"] {
            assert!(callback_code(
                &format!("GET /callback?state=a&code=one&{q} HTTP/1.1"),
                "a",
                &issuer
            )
            .unwrap()
            .is_err());
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { callback(listener, "confirmed", &issuer).await });
        for state in ["wrong", "confirmed"] {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            s.write_all(
                format!("GET /callback?code={state}&state={state} HTTP/1.1\r\n\r\n").as_bytes(),
            )
            .await
            .unwrap();
        }
        assert_eq!(
            timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            "confirmed"
        );
    }
}
