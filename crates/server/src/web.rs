//! The web page: the built dist, loaded into memory at start (it is small),
//! with a CSP that admits index.html's own inline scripts by hash.

use std::collections::HashMap;
use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use sha2::{Digest, Sha256};

pub struct Web {
    files: HashMap<String, (Bytes, &'static str)>,
    /// `script-src` sources for index.html's inline scripts.
    inline_hashes: String,
}

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn walk(root: &Path, dir: &Path, out: &mut HashMap<String, (Bytes, &'static str)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        if e.file_type()?.is_dir() {
            walk(root, &p, out)?;
        } else {
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let m = mime(&rel);
            out.insert(rel, (Bytes::from(std::fs::read(&p)?), m));
        }
    }
    Ok(())
}

/// The bodies of `<script>` elements without a `src`.
pub fn inline_scripts(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("<script") {
        let after = &rest[i..];
        let Some(gt) = after.find('>') else { break };
        let tag = &after[..gt];
        let body_start = gt + 1;
        let Some(end) = after[body_start..].find("</script>") else { break };
        if !tag.contains("src=") {
            out.push(&after[body_start..body_start + end]);
        }
        rest = &after[body_start + end..];
    }
    out
}

impl Web {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let mut files = HashMap::new();
        walk(dir, dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
        let index = files.get("index.html").ok_or_else(|| format!("{}: no index.html", dir.display()))?;
        let html = std::str::from_utf8(&index.0).map_err(|_| "index.html is not UTF-8".to_string())?;
        let inline_hashes = inline_scripts(html)
            .into_iter()
            .map(|s| format!(" 'sha256-{}'", STANDARD.encode(Sha256::digest(s.as_bytes()))))
            .collect();
        Ok(Self { files, inline_hashes })
    }

    pub fn csp(&self, frameable: bool) -> String {
        format!(
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'{}; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; font-src 'self'; connect-src 'self' https:; base-uri 'none'; \
             form-action 'none'; object-src 'none'; frame-ancestors {}",
            self.inline_hashes,
            if frameable { "*" } else { "'none'" }
        )
    }

    /// A file by request path; `/` and the app's routes are index.html.
    pub fn get(&self, path: &str) -> Option<(&Bytes, &'static str, bool)> {
        let rel = path.trim_start_matches('/');
        if rel.is_empty() || rel == "widget" {
            let (b, m) = self.files.get("index.html")?;
            return Some((b, m, false));
        }
        let (b, m) = self.files.get(rel)?;
        // Trunk names its outputs `name-<hash>.ext`: those never change.
        let immutable = rel.rsplit_once('-').is_some_and(|(_, h)| h.split('.').next().is_some_and(|h| h.len() >= 16));
        Some((b, m, immutable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_inline_scripts_only() {
        let html = r#"<script>a()</script><script src="/x.js"></script><script type="module">b()</script>"#;
        assert_eq!(inline_scripts(html), vec!["a()", "b()"]);
    }
}
