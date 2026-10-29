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
    fn debug_output_never_contains_the_key() {
        let fake = Fake::new(Ok(ok("x")));
        let t = OpenRouter::new(&fake, "m", Some("sk-secret".into()));
        assert!(!format!("{t:?}").contains("sk-secret"));
    }
}
