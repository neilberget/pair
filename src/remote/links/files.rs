//! A file message describes a blob. Only an explicit download command can
//! fetch it or choose a local path. Peer names are for display only.
use super::{Api, Channel, Message, check, crypto};
use crate::{Result, remote::escaped};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};
use zeroize::Zeroizing;

const MAX_FILE: usize = 10 * 1024 * 1024;
const REGULAR: &str = "choose a regular file. Pair refuses symlinks, directories and devices";
const DEST: &str = "choose a new file path. Pair will not overwrite a file, directory or symlink";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Limits {
    max_file_bytes: usize,
    max_total_bytes: usize,
    max_files: usize,
}

impl Limits {
    pub fn validate(&self) -> Result {
        check(
            (1..=MAX_FILE).contains(&self.max_file_bytes)
                && self.max_total_bytes > 0
                && self.max_files > 0,
        )
    }

    pub fn show(&self) {
        out!(
            "Files · up to {} each · {} total · {} files",
            size(self.max_file_bytes),
            size(self.max_total_bytes),
            self.max_files
        );
    }

    // Unannounced uploads also consume space. The relay enforces the
    // definitive room budget, including simultaneous uploads.
    pub fn available(&self, log: &[Message], bytes: usize) -> Result {
        let mut count = 0;
        let mut total = bytes;
        for file in log.iter().filter_map(|m| m.file.as_ref()) {
            count += 1;
            total += file.size;
        }
        if count >= self.max_files || total > self.max_total_bytes || bytes > self.max_file_bytes {
            return Err("room file limit reached".into());
        }
        Ok(())
    }
}

pub(super) fn size(bytes: usize) -> String {
    for (unit, label) in [(1024 * 1024, "MiB"), (1024, "KiB")] {
        if bytes.is_multiple_of(unit) {
            return format!("{} {label}", bytes / unit);
        }
    }
    if bytes == 1 {
        return "1 byte".into();
    }
    format!("{bytes} bytes")
}

#[derive(Serialize, Deserialize)]
pub(super) struct Meta {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: usize,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Meta {
    pub fn read(
        path: &str,
        note: Option<&str>,
        limits: &Limits,
    ) -> Result<(Self, Zeroizing<Vec<u8>>)> {
        let path = Path::new(path);
        // Avoid opening devices in the first place. Check the descriptor too
        // and never block on a FIFO swapped in after the first check.
        let source = fs::symlink_metadata(path).map_err(|e| format!("cannot inspect file: {e}"))?;
        if !source.is_file() {
            return Err(REGULAR.into());
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)
            .map_err(|e| format!("cannot open file: {e}"))?;
        let stat = file.metadata().map_err(|_| REGULAR)?;
        if !stat.is_file() {
            return Err(REGULAR.into());
        }
        if (stat.dev(), stat.ino()) != (source.dev(), source.ino()) {
            return Err("file changed while opening".into());
        }
        let max = limits.max_file_bytes;
        if stat.len() == 0 {
            return Err("cannot send an empty file".into());
        }
        if stat.len() > max as u64 {
            return Err(format!("file exceeds the room limit of {}", size(max)));
        }
        let mut data = Zeroizing::new(Vec::with_capacity(stat.len() as usize + 1));
        file.take(max as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| "cannot read file")?;
        if data.len() as u64 != stat.len() {
            return Err("file size changed while reading".into());
        }
        let name = basename(path.file_name().and_then(|n| n.to_str()).unwrap_or(""));
        let meta = Self {
            id: crypto::file_id()?,
            mime: mime(&name, &data).into(),
            name,
            size: data.len(),
            sha256: sha256(&data),
            note: note.map(str::to_owned),
        };
        Ok((meta, data))
    }

    pub fn validate(&mut self, limits: &Limits) -> Result {
        self.name = basename(&self.name);
        let token = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
        };
        check(
            crypto::key(&self.id)
                && (1..=limits.max_file_bytes).contains(&self.size)
                && self.sha256.len() == 64
                && self
                    .sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && self.mime.len() <= 128
                && self
                    .mime
                    .split_once('/')
                    .is_some_and(|(a, b)| token(a) && token(b)),
        )
    }

    fn verify(&self, plaintext: &[u8]) -> Result {
        if plaintext.len() != self.size || sha256(plaintext) != self.sha256 {
            return Err("file size or SHA-256 mismatch. Nothing saved".into());
        }
        Ok(())
    }
}

pub(super) fn download(
    api: &Api,
    room: &str,
    token: &str,
    channel: &Channel,
    log: &[Message],
    id: &str,
    dest: &str,
) -> Result {
    if !crypto::key(id) {
        return Err("invalid file ID".into());
    }
    let (side, meta) = log
        .iter()
        .filter_map(|m| m.file.as_ref().map(|f| (&m.side, f)))
        .find(|(_, f)| f.id == id)
        .ok_or("no authenticated message for this file ID")?;
    if dest.is_empty()
        || dest.ends_with('/')
        || !matches!(fs::symlink_metadata(dest), Err(e) if e.kind() == ErrorKind::NotFound)
    {
        return Err(DEST.into());
    }
    let mut bytes = Zeroizing::new(api.download(room, token, meta)?);
    let plaintext = channel.open_file(side, id, &mut bytes)?;
    meta.verify(plaintext)?;
    // The preflight above only avoids a wasted download. create_new is the
    // atomic no-overwrite check, including if a dangling link just appeared.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o644)
        .open(dest)
        .map_err(|e| format!("{DEST}: {e}"))?;
    if let Err(e) = file.write_all(plaintext).and_then(|_| file.sync_all()) {
        // A replacement at the same path does not belong to this download.
        if let (Ok(created), Ok(current)) = (file.metadata(), fs::symlink_metadata(dest))
            && (created.dev(), created.ino()) == (current.dev(), current.ino())
        {
            let _ = fs::remove_file(dest);
        }
        return Err(format!("could not save file: {e}"));
    }
    out!(
        "Downloaded {} · {} · {} · SHA-256 {}… · saved to {}",
        meta.name,
        size(meta.size),
        meta.mime,
        &meta.sha256[..12],
        escaped(dest)
    );
    Ok(())
}

fn sha256(data: &[u8]) -> String {
    digest(&SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn basename(input: &str) -> String {
    let name = input
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .replace(
            |c: char| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            },
            "",
        )
        .replace("..", "");
    let name = name.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    let mut end = name.len().min(128);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    match name[..end].trim_end() {
        "" => "file".into(),
        safe => safe.into(),
    }
}

fn mime(name: &str, data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    if data.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    if data.starts_with(b"PK\x03\x04")
        || data.starts_with(b"PK\x05\x06")
        || data.starts_with(b"PK\x07\x08")
    {
        return "application/zip";
    }
    let prefix = String::from_utf8_lossy(&data[..data.len().min(1024)]);
    let text = prefix.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with("<svg") || (text.starts_with("<?xml") && text.contains("<svg")) {
        return "image/svg+xml";
    }
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpeg" | "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "txt" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "htm" | "html" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "mts" | "cts" => "text/typescript",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_safe_bounded_basename_is_advertised_or_displayed() {
        assert_eq!(basename("/tmp/../.hero..png"), "heropng");
        assert_eq!(basename("C:\\tmp\\.a\n\x1b\u{202e}b.png"), "ab.png");
        assert_eq!(basename("./. . .."), "file");
        assert_eq!(basename(".../"), "file");
        assert_eq!(basename(&"例".repeat(50)), "例".repeat(42));
        assert_eq!(basename(&"a".repeat(129)).len(), 128);
    }

    #[test]
    fn magic_wins_then_extension_then_binary() {
        for (data, kind) in [
            (&b"\x89PNG\r\n\x1a\n"[..], "image/png"),
            (b"\xff\xd8\xff", "image/jpeg"),
            (b"GIF89a", "image/gif"),
            (b"RIFF1234WEBP", "image/webp"),
            (b" <?xml version='1.0'?><svg>", "image/svg+xml"),
            (b"%PDF-1.4", "application/pdf"),
            (b"PK\x03\x04", "application/zip"),
        ] {
            assert_eq!(mime("misleading.txt", data), kind);
        }
        for (name, kind) in [
            ("data.JSON", "application/json"),
            ("text.txt", "text/plain"),
            ("README.md", "text/markdown"),
            ("index.html", "text/html"),
            ("styles.css", "text/css"),
            ("main.js", "text/javascript"),
            ("main.ts", "text/typescript"),
            ("icon.jpg", "image/jpeg"),
            ("bytes", "application/octet-stream"),
        ] {
            assert_eq!(mime(name, b"data"), kind);
        }
    }

    #[test]
    fn authenticated_metadata_still_needs_validation_and_a_matching_digest() {
        let limits = Limits {
            max_file_bytes: 100,
            max_total_bytes: 200,
            max_files: 2,
        };
        let mut meta = Meta {
            id: crypto::file_id().unwrap(),
            name: "../.hidden".into(),
            mime: "text/plain".into(),
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            note: None,
        };
        meta.validate(&limits).unwrap();
        assert_eq!(meta.name, "hidden");
        meta.verify(b"abc").unwrap();
        assert!(meta.verify(b"abd").is_err());
        meta.size = 2;
        assert!(meta.verify(b"abc").is_err());
        for size in [0, 101, usize::MAX] {
            meta.size = size;
            assert!(meta.validate(&limits).is_err());
        }
        meta.size = 3;
        meta.mime.push('\x1b');
        assert!(meta.validate(&limits).is_err());
        meta.mime.pop();
        meta.sha256 = "A".repeat(64);
        assert!(meta.validate(&limits).is_err());
    }
}
