use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

pub struct SendmailBackend {
    pub path: PathBuf,
    pub default_from: String,
}

impl SendmailBackend {
    pub fn new(path: &str, default_from: &str) -> Self {
        Self {
            path: PathBuf::from(path),
            default_from: default_from.to_string(),
        }
    }

    pub async fn send(&self, from: &str, to: &str, subject: &str, body: &str) -> Result<(), String> {
        let from = if from.is_empty() {
            &self.default_from
        } else {
            from
        };

        let content_type = if body.trim_start().starts_with('<') || body.to_lowercase().contains("<html") {
            "text/html; charset=utf-8"
        } else {
            "text/plain; charset=utf-8"
        };

        let message = format!(
            "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nContent-Type: {content_type}\r\nMIME-Version: 1.0\r\n\r\n{body}\r\n"
        );

        let mut child = tokio::process::Command::new(&self.path)
            .args(["-f", from, "-t", "-i", "--"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn sendmail failed: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(message.as_bytes())
                .await
                .map_err(|e| format!("write to sendmail stdin failed: {e}"))?;
            stdin
                .shutdown()
                .await
                .map_err(|e| format!("shutdown stdin failed: {e}"))?;
        }

        let output = child
            .wait_with_output()
            .await
            .map_err(|e| format!("wait sendmail failed: {e}"))?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!(
                "sendmail exit {}: {}",
                output.status,
                stderr.trim()
            ))
        }
    }
}
