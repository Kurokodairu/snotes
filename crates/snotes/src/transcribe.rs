//! Handwriting to text. `Transcriber` is the seam: OpenRouter while testing,
//! a local backend (Ollama) later. Nothing here touches the GTK thread; callers
//! run it on a worker. Transcripts are a derived layer and never replace ink.

use base64::Engine as _;
use serde_json::{json, Value};
use std::fmt;

pub const KEY_VAR: &str = "OPENROUTER_API_KEY";
const ENDPOINT: &str = "https://openrouter.ai/api/v1/chat/completions";
const PROMPT: &str = "Transcribe the handwriting in this image exactly. \
Write maths as LaTeX between $ signs. Keep the original language (often Norwegian). \
Reply with the transcription only; write [illegible] for words you cannot read.";

/// Whether an API key is in the environment (its value is never shown).
pub fn key_is_set() -> bool {
    std::env::var(KEY_VAR).is_ok_and(|k| !k.trim().is_empty())
}

#[derive(Debug, PartialEq)]
pub enum TranscribeError {
    /// No API key in the environment.
    NoKey,
    Transport(String),
    /// The service answered, but not with a transcript.
    Response(String),
}

impl fmt::Display for TranscribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey => write!(f, "{KEY_VAR} is not set"),
            Self::Transport(e) => write!(f, "request failed: {e}"),
            Self::Response(e) => write!(f, "unexpected answer: {e}"),
        }
    }
}

pub trait Transcriber {
    /// `png` is one rendered row. `slide_text` is the slide's own text, which
    /// helps with names and symbols.
    fn transcribe(&self, png: &[u8], slide_text: Option<&str>) -> Result<String, TranscribeError>;
}

/// Sends a JSON body with a bearer key and returns the response body.
pub trait Transport {
    fn post_json(&self, url: &str, key: &str, body: &str) -> Result<String, TranscribeError>;
}

/// One POST through the `curl` binary: no HTTP dependency, TLS from the
/// system. The key goes in through curl's stdin config, never the argument
/// list (which any user can read in `ps`); the body, which holds only a row
/// image, goes through a private temp file.
pub struct Curl;

impl Transport for Curl {
    fn post_json(&self, url: &str, key: &str, body: &str) -> Result<String, TranscribeError> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let bad = |e: &dyn fmt::Display| TranscribeError::Transport(e.to_string());
        if key.contains(['"', '\\', '\n', '\r']) {
            return Err(TranscribeError::Transport("key has odd characters".into()));
        }
        let mut file = tempfile_in_runtime_dir().map_err(|e| bad(&e))?;
        file.write_all(body.as_bytes()).map_err(|e| bad(&e))?;
        let config = format!(
            "url = \"{url}\"\nheader = \"Authorization: Bearer {key}\"\n\
             header = \"Content-Type: application/json\"\n\
             data-binary = \"@{}\"\nsilent\nmax-time = 120\n",
            file.path.display()
        );
        let mut child = Command::new("curl")
            .args(["--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| bad(&e))?;
        child
            .stdin
            .take()
            .ok_or_else(|| bad(&"no stdin"))?
            .write_all(config.as_bytes())
            .map_err(|e| bad(&e))?;
        let out = child.wait_with_output().map_err(|e| bad(&e))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(bad(&format!("curl: {}", err.trim())));
        }
        String::from_utf8(out.stdout).map_err(|e| bad(&e))
    }
}

/// A 0600 file that is removed on drop.
struct TempBody {
    path: std::path::PathBuf,
    file: std::fs::File,
}

impl std::io::Write for TempBody {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Drop for TempBody {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn tempfile_in_runtime_dir() -> std::io::Result<TempBody> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!(
        "snotes-body-{}-{}.json",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok(TempBody { path, file })
}

pub struct OpenRouter<T: Transport> {
    transport: T,
    model: String,
    key: Option<String>,
}

// Hand-written so the key can never end up in a log.
impl<T: Transport> fmt::Debug for OpenRouter<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenRouter")
            .field("model", &self.model)
            .field("key", &self.key.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl<T: Transport> OpenRouter<T> {
    pub fn new(transport: T, model: &str, key: Option<String>) -> Self {
        Self {
            transport,
            model: model.to_string(),
            key: key.filter(|k| !k.trim().is_empty()),
        }
    }

    pub fn from_env(transport: T, model: &str) -> Self {
        Self::new(transport, model, std::env::var(KEY_VAR).ok())
    }

    fn request_body(&self, png: &[u8], slide_text: Option<&str>) -> String {
        let mut text = PROMPT.to_string();
        if let Some(t) = slide_text.filter(|t| !t.trim().is_empty()) {
            text.push_str("\n\nText on the slide, for context only:\n");
            text.push_str(t);
        }
        let image = base64::engine::general_purpose::STANDARD.encode(png);
        json!({
            "model": self.model,
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": text},
                    {"type": "image_url",
                     "image_url": {"url": format!("data:image/png;base64,{image}")}},
                ],
            }],
        })
        .to_string()
    }
}

fn parse_response(body: &str) -> Result<String, TranscribeError> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| TranscribeError::Response(e.to_string()))?;
    if let Some(msg) = v.pointer("/error/message").and_then(Value::as_str) {
        return Err(TranscribeError::Response(msg.to_string()));
    }
    v.pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .ok_or_else(|| TranscribeError::Response("no choices[0].message.content".into()))
}

impl<T: Transport> Transcriber for OpenRouter<T> {
    fn transcribe(&self, png: &[u8], slide_text: Option<&str>) -> Result<String, TranscribeError> {
        let key = self.key.as_deref().ok_or(TranscribeError::NoKey)?;
        let body = self.request_body(png, slide_text);
        parse_response(&self.transport.post_json(ENDPOINT, key, &body)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        answer: Result<String, TranscribeError>,
        seen: RefCell<Vec<(String, String, String)>>,
    }

    impl Fake {
        fn new(answer: Result<String, TranscribeError>) -> Self {
            Self {
                answer,
                seen: RefCell::default(),
            }
        }
    }

    impl Transport for &Fake {
        fn post_json(&self, url: &str, key: &str, body: &str) -> Result<String, TranscribeError> {
            self.seen
                .borrow_mut()
                .push((url.into(), key.into(), body.into()));
            match &self.answer {
                Ok(s) => Ok(s.clone()),
                Err(TranscribeError::Transport(e)) => Err(TranscribeError::Transport(e.clone())),
                Err(_) => unreachable!(),
            }
        }
    }

    fn ok(content: &str) -> String {
        json!({"choices": [{"message": {"content": content}}]}).to_string()
    }

    #[test]
    fn sends_model_image_and_slide_text_and_returns_trimmed_text() {
        let fake = Fake::new(Ok(ok("  $E=mc^2$ \n")));
        let t = OpenRouter::new(&fake, "some/model", Some("sk-secret".into()));
        let out = t.transcribe(b"\x89PNG", Some("Energy")).unwrap();
        assert_eq!(out, "$E=mc^2$");
        let seen = fake.seen.borrow();
        let (url, key, body) = &seen[0];
        assert_eq!(url, ENDPOINT);
        assert_eq!(key, "sk-secret");
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["model"], "some/model");
        let parts = &v["messages"][0]["content"];
        assert!(parts[0]["text"].as_str().unwrap().contains("Energy"));
        let url = parts[1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn slide_text_is_optional() {
        let fake = Fake::new(Ok(ok("x")));
        let t = OpenRouter::new(&fake, "m", Some("k".into()));
        t.transcribe(b"p", Some("  ")).unwrap();
        let seen = fake.seen.borrow();
        assert!(!seen[0].2.contains("for context only"));
    }

    #[test]
    fn a_missing_or_blank_key_fails_before_any_request() {
        let fake = Fake::new(Ok(ok("x")));
        for key in [None, Some("  ".to_string())] {
            let t = OpenRouter::new(&fake, "m", key);
            assert_eq!(t.transcribe(b"p", None), Err(TranscribeError::NoKey));
        }
        assert!(fake.seen.borrow().is_empty());
    }

    #[test]
    fn service_errors_and_odd_bodies_are_errors_not_panics() {
        for body in [
            json!({"error": {"message": "rate limited"}}).to_string(),
            "not json".to_string(),
            json!({"choices": []}).to_string(),
        ] {
            let fake = Fake::new(Ok(body));
            let t = OpenRouter::new(&fake, "m", Some("k".into()));
            assert!(matches!(
                t.transcribe(b"p", None),
                Err(TranscribeError::Response(_))
            ));
        }
        let fake = Fake::new(Err(TranscribeError::Transport("offline".into())));
        let t = OpenRouter::new(&fake, "m", Some("k".into()));
        assert_eq!(
            t.transcribe(b"p", None),
            Err(TranscribeError::Transport("offline".into()))
        );
    }

    #[test]
    fn curl_posts_the_body_with_the_bearer_key() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            while !String::from_utf8_lossy(&got).contains("{\"a\":1}") {
                let n = c.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            let reply = "{\"ok\":true}";
            write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            String::from_utf8_lossy(&got).into_owned()
        });
        let out = Curl.post_json(&url, "sk-test", "{\"a\":1}").unwrap();
        assert_eq!(out, "{\"ok\":true}");
        let request = server.join().unwrap().to_lowercase();
        assert!(request.contains("authorization: bearer sk-test"));
        assert!(request.contains("content-type: application/json"));
    }

    #[test]
    fn curl_reports_a_refused_connection_as_a_transport_error() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        drop(l);
        assert!(matches!(
            Curl.post_json(&url, "k", "{}"),
            Err(TranscribeError::Transport(_))
        ));
    }

    #[test]
    fn debug_output_never_contains_the_key() {
        let fake = Fake::new(Ok(ok("x")));
        let t = OpenRouter::new(&fake, "m", Some("sk-secret".into()));
        assert!(!format!("{t:?}").contains("sk-secret"));
    }
}
