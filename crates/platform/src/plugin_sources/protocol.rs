//! Static plugin source protocol. Requests contain only an address and an optional ETag.

use rigpanel_plugin_package::loader::PackageFormat;
use std::fmt;

mod http;
mod index;

pub(super) use http::stream_artifact_cancellable;
pub use http::{
    HttpResponse, HttpTransport, HttpsTransport, IndexResponse, fetch_index, stream_artifact,
};
pub use index::{
    Entry, Incompatibility, Index, MAX_INDEX_BYTES, MAX_INDEX_ENTRIES, OfficialKeys, OfficialStamp,
    VerificationStatus, Version, official_message, parse_index, sha256_hex,
};
pub use url::Url;

pub const OFFICIAL_INDEX_URL: &str = "https://izrino.github.io/RigPanel-Plugins/index.json";
const MAX_ENTRY_URL_BYTES: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    InvalidIndexUrl,
    InvalidArtifactUrl,
    InvalidIndex,
    UnsupportedIndexVersion,
    IndexTooLarge,
    TooManyEntries,
    InvalidVersion,
    InvalidOfficialPayload,
    MissingSignature,
    UnknownSigningKey,
    InvalidSignature,
    InvalidOfficialKeyset,
    UnexpectedRedirect,
    InvalidRedirect,
    HttpStatus(u16),
    InvalidContentEncoding,
    Network,
    Timeout,
    Certificate,
    ArtifactTooLarge,
    Cancelled,
    Io,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidIndexUrl => "索引地址须为有效的 HTTPS URL",
            Self::InvalidArtifactUrl => "制品地址无效或未固定版本",
            Self::InvalidIndex => "插件索引格式或内容无效",
            Self::UnsupportedIndexVersion => "不支持该插件索引版本",
            Self::IndexTooLarge => "插件索引超过 512 KiB",
            Self::TooManyEntries => "插件索引超过 512 条",
            Self::InvalidVersion => "版本须为 MAJOR.MINOR.PATCH 格式的稳定版本",
            Self::InvalidOfficialPayload => "官方插件源身份或序号无效",
            Self::MissingSignature => "官方插件索引缺少签名",
            Self::UnknownSigningKey => "官方插件索引签名公钥不受信任",
            Self::InvalidSignature => "插件索引签名无效",
            Self::InvalidOfficialKeyset => "官方插件索引公钥配置无效",
            Self::UnexpectedRedirect => "地址返回了不允许的重定向",
            Self::InvalidRedirect => "制品重定向地址无效或主机不受支持",
            Self::HttpStatus(status) => return write!(f, "服务器返回 HTTP {status}"),
            Self::InvalidContentEncoding => "服务器未返回原始响应体",
            Self::Network => "无法连接插件源或读取响应",
            Self::Timeout => "插件源请求超时",
            Self::Certificate => "HTTPS 证书或主机名校验失败",
            Self::ArtifactTooLarge => "下载制品超过声明长度或包限额",
            Self::Cancelled => "制品下载已取消",
            Self::Io => "无法写入下载临时区",
        })
    }
}

impl std::error::Error for ProtocolError {}

/// The effective HTTPS index address, also used as the network source identity.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct IndexUrl(Url);

impl IndexUrl {
    pub fn parse(raw: &str) -> Result<Self, ProtocolError> {
        let mut url = strict_https(raw).ok_or(ProtocolError::InvalidIndexUrl)?;
        if url.host_str() == Some("github.com")
            && url.port().is_none()
            && url.query().is_none()
            && let Some((owner, repo)) = github_repository(raw_path(raw))
        {
            let pages = format!(
                "https://{}.github.io/{repo}/index.json",
                owner.to_ascii_lowercase()
            );
            return Url::parse(&pages)
                .map(Self)
                .map_err(|_| ProtocolError::InvalidIndexUrl);
        }
        if url.path().contains('%') {
            url.set_path(&canonical_path(url.path()));
        }
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn url(&self) -> &Url {
        &self.0
    }
}

impl fmt::Display for IndexUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn github_repository(path: &str) -> Option<(&str, &str)> {
    let path = path.strip_prefix('/')?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    github_coordinates(owner, repo).then_some((owner, repo))
}

fn github_coordinates(owner: &str, repo: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= 63
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !matches!(repo, "" | "." | "..")
        && repo
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn strict_https(raw: &str) -> Option<Url> {
    // URL parsers can silently discard some whitespace and an empty userinfo.
    // Reject raw syntax that must not be normalized away before parsing.
    if raw
        .chars()
        .any(|character| character.is_control() || matches!(character, '\\' | ' ' | '#'))
        || !raw.split('%').skip(1).all(|escaped| {
            escaped
                .as_bytes()
                .get(..2)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return None;
    }
    let (scheme, tail) = raw.split_once("://")?;
    let authority = tail.split(['/', '?']).next()?;
    if !scheme.eq_ignore_ascii_case("https") || authority.is_empty() || authority.contains('@') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn canonical_path(path: &str) -> String {
    let mut parts = path.split('%');
    let mut canonical = parts.next().unwrap_or_default().to_owned();
    for escaped in parts {
        // strict_https and Url's serialized path guarantee valid triplets.
        let (hex, rest) = escaped.split_at(2);
        let byte = u8::from_str_radix(hex, 16).expect("validated percent escape");
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            canonical.push(char::from(byte));
        } else {
            canonical.push('%');
            canonical.push_str(&hex.to_ascii_uppercase());
        }
        canonical.push_str(rest);
    }
    canonical
}

/// Return the path *before* WHATWG URL parsing can remove dot segments.
fn raw_path(https_url: &str) -> &str {
    https_url
        .split_once("://")
        .and_then(|(_, tail)| tail.split('?').next())
        .and_then(|host_and_path| host_and_path.find('/').map(|i| &host_and_path[i..]))
        .unwrap_or_default()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Artifact {
    url: Url,
    relative_path: Option<String>,
    release: bool,
}

impl Artifact {
    pub fn parse(
        raw: &str,
        index: &IndexUrl,
        raw_sha256: &str,
        format: PackageFormat,
    ) -> Result<Self, ProtocolError> {
        let invalid = ProtocolError::InvalidArtifactUrl;
        if raw.len() > MAX_ENTRY_URL_BYTES
            || !is_lower_hex(raw_sha256, 64)
            || raw
                .chars()
                .any(|c| c.is_control() || matches!(c, '\\' | ' ' | '#'))
        {
            return Err(invalid);
        }

        if raw.contains("://") {
            let url = strict_https(raw).ok_or(invalid)?;
            let segments = raw_path(raw).strip_prefix('/').ok_or(invalid)?;
            let segments = segments.split('/').collect::<Vec<_>>();
            let decoded = segments
                .iter()
                .map(|s| decode_safe_segment(s))
                .collect::<Option<Vec<_>>>()
                .ok_or(invalid)?;
            if !decoded
                .last()
                .is_some_and(|name| package_name(name, format))
            {
                return Err(invalid);
            }
            let release = match url.host_str().map(|host| host.trim_end_matches('.')) {
                Some("raw.githubusercontent.com") => {
                    if url.port().is_some()
                        || !matches!(segments.as_slice(), [owner, repo, commit, _, ..]
                            if github_coordinates(owner, repo) && is_commit(commit))
                    {
                        return Err(invalid);
                    }
                    false
                }
                Some("github.com") => {
                    if url.port().is_some()
                        || !matches!(segments.as_slice(), [owner, repo, "releases", "download", _, _]
                            if github_coordinates(owner, repo))
                        || ["latest", "head"]
                            .iter()
                            .any(|reserved| decoded[4].eq_ignore_ascii_case(reserved))
                    {
                        return Err(invalid);
                    }
                    true
                }
                Some(
                    "codeload.github.com"
                    | "api.github.com"
                    | "release-assets.githubusercontent.com",
                ) => {
                    return Err(invalid);
                }
                _ => {
                    if !has_artifact_tail(&segments, raw_sha256) {
                        return Err(invalid);
                    }
                    false
                }
            };
            Ok(Self {
                url,
                relative_path: None,
                release,
            })
        } else {
            let segments = raw.split('/').collect::<Vec<_>>();
            if raw.contains('?') || segments.len() != 4 || !has_artifact_tail(&segments, raw_sha256)
            {
                return Err(invalid);
            }
            let name = decode_safe_segment(segments[3]).ok_or(invalid)?;
            if !package_name(&name, format) {
                return Err(invalid);
            }
            Ok(Self {
                url: index.url().join(raw).map_err(|_| invalid)?,
                relative_path: Some(format!("artifacts/{}/{raw_sha256}/{name}", segments[1])),
                release: false,
            })
        }
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// Validated UTF-8 filesystem spelling of an index-relative reference.
    pub fn relative_path(&self) -> Option<&str> {
        self.relative_path.as_deref()
    }
}

fn has_artifact_tail(segments: &[&str], raw_sha256: &str) -> bool {
    matches!(segments, [.., "artifacts", commit, sha, _] if is_commit(commit) && *sha == raw_sha256)
}

fn is_commit(raw: &str) -> bool {
    raw.len() == 40 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_lower_hex(raw: &str, len: usize) -> bool {
    raw.len() == len && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn decode_safe_segment(encoded: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.as_bytes();
    while let Some((&first, rest)) = bytes.split_first() {
        if first == b'%' {
            let mut byte = [0];
            hex::decode_to_slice(rest.get(..2)?, &mut byte).ok()?;
            decoded.push(byte[0]);
            bytes = &rest[2..];
        } else {
            decoded.push(first);
            bytes = rest;
        }
    }
    let segment = String::from_utf8(decoded).ok()?;
    // Disallow a second layer of percent decoding and Windows separators/streams.
    if matches!(segment.as_str(), "" | "." | "..")
        || segment.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | '%' | ':' | '?' | '#' | '*' | '"' | '<' | '>' | '|'
                )
        })
    {
        return None;
    }
    Some(segment)
}

fn package_name(name: &str, format: PackageFormat) -> bool {
    let Some(stem) = name.strip_suffix(format.suffix()) else {
        return false;
    };
    let windows_stem = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_lowercase();
    !matches!(
        windows_stem.as_str(),
        "" | "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) && !["com", "lpt"].iter().any(|prefix| {
        windows_stem.strip_prefix(prefix).is_some_and(|number| {
            matches!(
                number,
                "0" | "1"
                    | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
    })
}
