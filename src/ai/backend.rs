//! Model backends. The trait is deliberately small: send a system prompt and
//! a user prompt, get text back. The built-in OpenAI-compatible backend works
//! with Ollama, llama.cpp server, LM Studio, vLLM and hosted endpoints.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{AiBackendSetting, AiConfig};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait ModelBackend: Send + Sync {
    /// Short model name shown in the UI.
    fn name(&self) -> String;
    fn complete<'a>(&'a self, system: &'a str, user: &'a str) -> BoxFuture<'a, Result<String, String>>;
}

#[derive(Debug, Clone)]
pub struct OpenAiBackend {
    client: reqwest::Client,
    base_url: String,
    model: String,
    api_key: Option<String>,
    timeout: Duration,
}

impl OpenAiBackend {
    /// True when the config asks for a model and names one.
    pub fn configured(ai: &AiConfig) -> bool {
        ai.backend != AiBackendSetting::Rules && !ai.model.trim().is_empty()
    }

    pub fn from_config(ai: &AiConfig) -> Option<Self> {
        if !Self::configured(ai) {
            return None;
        }
        let api_key = std::env::var(&ai.api_key_env).ok().filter(|k| !k.trim().is_empty());
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        Some(OpenAiBackend {
            client,
            base_url: ai.base_url.trim_end_matches('/').to_string(),
            model: ai.model.trim().to_string(),
            api_key,
            timeout: Duration::from_secs(ai.timeout_secs.clamp(3, 120)),
        })
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    async fn request(&self, system: &str, user: &str, json_mode: bool) -> Result<(u16, String), String> {
        let mut body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ],
            "temperature": 0.2,
            "stream": false
        });
        if json_mode {
            body["response_format"] = json!({"type": "json_object"});
        }
        let mut req = self.client.post(self.endpoint()).timeout(self.timeout).json(&body);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| format!("model request failed: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|e| format!("model response read failed: {e}"))?;
        Ok((status, text))
    }
}

/// Extract the assistant message text from an OpenAI-compatible response.
pub fn parse_completion(body: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("model response was not JSON: {e}"))?;
    if let Some(err) = v.get("error") {
        let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
        return Err(format!("model error: {msg}"));
    }
    let content = v
        .pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .or_else(|| v.pointer("/choices/0/text").and_then(|c| c.as_str()))
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        return Err("model returned an empty message".into());
    }
    Ok(content)
}

impl ModelBackend for OpenAiBackend {
    fn name(&self) -> String {
        self.model.clone()
    }

    fn complete<'a>(&'a self, system: &'a str, user: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            // Ask for a JSON object when the server supports it; retry plain if rejected.
            let (status, text) = self.request(system, user, true).await?;
            let (status, text) = if status == 400 || status == 422 {
                self.request(system, user, false).await?
            } else {
                (status, text)
            };
            if !(200..300).contains(&status) {
                let snippet: String = text.chars().take(160).collect();
                return Err(format!("model returned HTTP {status}: {snippet}"));
            }
            parse_completion(&text)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_rules_by_backend() {
        let mut ai = AiConfig::default();
        assert!(!OpenAiBackend::configured(&ai)); // empty model
        ai.model = "llama3.2".into();
        assert!(OpenAiBackend::configured(&ai)); // auto + model
        ai.backend = AiBackendSetting::Rules;
        assert!(!OpenAiBackend::configured(&ai));
        assert!(OpenAiBackend::from_config(&ai).is_none());
        ai.backend = AiBackendSetting::Model;
        assert!(OpenAiBackend::from_config(&ai).is_some());
    }

    #[test]
    fn parses_chat_completion() {
        let body = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"  {\"headline\":\"ok\"}  "}}]}"#;
        assert_eq!(parse_completion(body).unwrap(), "{\"headline\":\"ok\"}");
        let text = r#"{"choices":[{"text":"hello"}]}"#;
        assert_eq!(parse_completion(text).unwrap(), "hello");
    }

    #[test]
    fn completion_errors_are_clear() {
        assert!(parse_completion("not json").unwrap_err().contains("not JSON"));
        assert!(parse_completion(r#"{"error":{"message":"model not found"}}"#).unwrap_err().contains("model not found"));
        assert!(parse_completion(r#"{"choices":[{"message":{"content":"   "}}]}"#).unwrap_err().contains("empty"));
    }

    #[tokio::test]
    async fn backend_against_local_test_server() {
        // Minimal HTTP server that answers like an OpenAI-compatible endpoint.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for i in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, body) = if i == 0 && req.contains("response_format") {
                    // Simulate a server that rejects response_format.
                    ("400 Bad Request", "bad request".to_string())
                } else {
                    ("200 OK", r#"{"choices":[{"message":{"content":"{\"headline\":\"hi\"}"}}]}"#.to_string())
                };
                let resp = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        let backend = OpenAiBackend {
            client: reqwest::Client::new(),
            base_url: format!("http://{addr}/v1"),
            model: "test-model".into(),
            api_key: None,
            timeout: Duration::from_secs(5),
        };
        assert_eq!(backend.complete("sys", "user").await.unwrap(), "{\"headline\":\"hi\"}");
        server.await.unwrap();
    }
}
