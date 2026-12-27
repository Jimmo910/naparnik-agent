//! Binary editor blocks are data, never commands, paths to open or text for the model.

use std::path::{Path, PathBuf};

use naparnik_api::attachment_filename;
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::permissions::attachments::{CheckedAttachment, ReadReason};
use serde_json::Value;

use super::rpc::{Failure, INVALID_PARAMS};
use super::{prompt, text};
use crate::attachments::Draft;

/// Deliberately neither Debug nor serializable.
pub(super) struct Binary {
    uri: Option<String>,
    mime: Option<String>,
    encoded: String,
    image: bool,
}

impl Binary {
    pub(super) fn image(block: &Value) -> Option<Self> {
        let uri = match &block["uri"] {
            Value::Null => None,
            uri => Some(uri.as_str()?.to_owned()),
        };
        Some(Self {
            uri,
            mime: Some(block["mimeType"].as_str()?.to_owned()),
            encoded: block["data"].as_str()?.to_owned(),
            image: true,
        })
    }

    pub(super) fn resource(resource: &Value, uri: &str) -> Option<Self> {
        if !resource["text"].is_null() || uri.is_empty() {
            return None;
        }
        let mime = match &resource["mimeType"] {
            Value::Null => None,
            mime => Some(mime.as_str()?.to_owned()),
        };
        Some(Self {
            uri: Some(uri.to_owned()),
            mime,
            encoded: resource["blob"].as_str()?.to_owned(),
            image: false,
        })
    }

    fn checked(
        &self,
        index: usize,
        policy: &PermissionPolicy,
        cwd: &Path,
    ) -> Result<(CheckedAttachment, Vec<ReadReason>), String> {
        let (mut name, path) = self
            .uri
            .as_deref()
            .map(source)
            .transpose()?
            .unwrap_or_default();
        let reasons = CheckedAttachment::embedded_access(&name, policy, cwd, path.as_deref())
            .map_err(|e| e.to_string())?;
        if let Some(mime) = &self.mime {
            let ext = extension(mime)?;
            if self.image {
                name = image_name(&name, index, ext);
            } else if !matches_extension(&name, ext) {
                return Err(text::BAD_TYPE.to_owned());
            }
        }
        let bytes = decode(&self.encoded).ok_or(text::BAD_DATA)?;
        let result = if self.image {
            CheckedAttachment::picture(&name, bytes)
        } else {
            CheckedAttachment::embedded(&name, bytes)
        };
        Ok((result.map_err(|e| e.to_string())?, reasons))
    }
}

fn image_name(name: &str, index: usize, ext: &str) -> String {
    // Editors may re-encode a picture and keep the original URI.
    if matches_extension(name, ext) {
        return name.to_owned();
    }
    match Path::new(name).file_stem().and_then(|s| s.to_str()) {
        Some(stem) if !stem.trim().is_empty() => format!("{stem}.{ext}"),
        _ => format!("image-{index}.{ext}"),
    }
}

fn source(uri: &str) -> Result<(String, Option<PathBuf>), &'static str> {
    let address = uri.split(['?', '#']).next().unwrap_or_default();
    let path = if let Some(local) = prompt::file_path(address) {
        if let Some((_, rest)) = address.split_once("://")
            && let Some(host) = rest.split('/').next()
            && !host.is_empty()
            && !host.eq_ignore_ascii_case("localhost")
        {
            return Err(text::BAD_URI);
        }
        local
    } else if let Some((scheme, rest)) = address.split_once(':')
        && scheme.len() > 1
        && !scheme.contains(['/', '\\'])
    {
        if scheme.eq_ignore_ascii_case("data") {
            return Err(text::BAD_URI);
        }
        let resource = match rest.strip_prefix("//") {
            Some(host) => host.split_once('/').map_or("", |(_, path)| path),
            None => rest,
        };
        let decoded = prompt::percent_decoded(resource);
        return Ok((attachment_filename(&decoded).to_owned(), None));
    } else {
        prompt::percent_decoded(address)
    };
    let name = attachment_filename(&path).to_owned();
    Ok((name, Some(PathBuf::from(path))))
}

fn matches_extension(name: &str, ext: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, suffix)| {
        suffix.eq_ignore_ascii_case(ext) || (ext == "jpg" && suffix.eq_ignore_ascii_case("jpeg"))
    })
}

fn extension(mime: &str) -> Result<&'static str, &'static str> {
    match mime.to_ascii_lowercase().as_str() {
        "image/png" => Ok("png"),
        "image/jpeg" => Ok("jpg"),
        "image/gif" => Ok("gif"),
        "image/webp" => Ok("webp"),
        "application/pdf" => Ok("pdf"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Ok("docx"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Ok("xlsx"),
        _ => Err(text::BAD_TYPE),
    }
}

pub(super) struct Batch {
    pub(super) draft: Draft,
    pub(super) questions: Vec<(ReadReason, String)>,
}

pub(super) fn check(
    files: Vec<Binary>,
    policy: &PermissionPolicy,
    cwd: &Path,
) -> Result<Batch, Failure> {
    let invalid = |message: String| Failure::new(INVALID_PARAMS, message);
    let mut draft = Draft::default();
    let mut questions = Vec::new();
    for (i, binary) in files.into_iter().enumerate() {
        let (file, reasons) = binary.checked(i + 1, policy, cwd).map_err(invalid)?;
        for reason in reasons {
            let label =
                naparnik_core::slash::files::text::mark(i, file.filename(), file.size_bytes());
            questions.push((reason, label));
        }
        draft
            .add_checked(file)
            .map_err(|e| invalid(e.to_string()))?;
    }
    Ok(Batch { draft, questions })
}

// Standard padded base64. The RPC reader bounds the complete encoded request before parsing.
fn decode(encoded: &str) -> Option<Vec<u8>> {
    if !encoded.len().is_multiple_of(4) {
        return None;
    }
    let data = encoded.trim_end_matches('=');
    if encoded.len() - data.len() > 2 {
        return None;
    }
    let mut bytes = Vec::with_capacity(encoded.len() / 4 * 3);
    let mut bits = 0u16;
    let mut count = 0;
    for c in data.bytes() {
        let digit = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u16::from(digit);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    (bits == 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_keep_their_location_but_remote_names_drop_the_authority() {
        assert_eq!(
            source("..%2Fnotes%2Fa.pdf?x#y").unwrap(),
            ("a.pdf".into(), Some(PathBuf::from("../notes/a.pdf")))
        );
        assert_eq!(
            source("https://example.org/folder/b.pdf").unwrap(),
            ("b.pdf".into(), None)
        );
        assert!(source("file://example.org/a.pdf").is_err());
        assert!(source("data:image/png;base64,AAA=").is_err());
    }

    #[test]
    fn padding_and_unused_bits_must_be_canonical() {
        for (input, output) in [
            ("YQ==", b"a".as_slice()),
            ("YWI=", b"ab"),
            ("YWJj", b"abc"),
            ("+/8=", b"\xfb\xff"),
        ] {
            assert_eq!(decode(input).as_deref(), Some(output));
        }
        for input in ["YQ", "YQ= ", "a===", "YY==", "=aaa", "AA=A", "YWL=", "===="] {
            assert_eq!(decode(input), None);
        }
    }
}
