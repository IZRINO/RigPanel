use super::{Artifact, IndexUrl, MAX_INDEX_BYTES, ProtocolError, Url, strict_https};
use rigpanel_plugin_package::loader::MAX_PACKAGE_BYTES;
use std::{
    error::Error,
    io::{self, Read, Write},
    time::Duration,
};

#[cfg(test)]
mod tests;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const RELEASE_CDN: &str = "release-assets.githubusercontent.com";
const MAX_ETAG_BYTES: usize = 1024;

pub trait HttpTransport: Send + Sync {
    fn get(&self, url: &Url, etag: Option<&str>) -> Result<HttpResponse, ProtocolError>;
}

pub struct HttpResponse {
    pub status: u16,
    pub etag: Option<String>,
    pub location: Option<String>,
    pub content_encoding: Option<String>,
    pub body: Box<dyn Read>,
}

pub struct HttpsTransport(ureq::Agent);

impl Default for HttpsTransport {
    fn default() -> Self {
        Self(https_builder().build())
    }
}

fn https_builder() -> ureq::AgentBuilder {
    ureq::builder()
        .try_proxy_from_env(false)
        .https_only(true)
        .redirects(0)
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent("RigPanel")
        .max_idle_connections(0)
}

impl HttpTransport for HttpsTransport {
    fn get(&self, url: &Url, etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
        if strict_https(url.as_str()).is_none() {
            return Err(ProtocolError::InvalidIndexUrl);
        }
        let mut request = self.0.get(url.as_str()).set("Accept-Encoding", "identity");
        if let Some(etag) = etag.filter(|tag| valid_etag(tag)) {
            request = request.set("If-None-Match", etag);
        }
        let response = match request.call() {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(error) => return Err(network_error(&error)),
        };
        let names = response.headers_names();
        let header_count = |name| names.iter().filter(|n| n.as_str() == name).count();
        let single = |name| {
            (header_count(name) == 1)
                .then(|| response.header(name).map(str::to_owned))
                .flatten()
        };
        let content_encoding = if header_count("content-encoding") == 0 {
            None
        } else {
            Some(single("content-encoding").unwrap_or_default())
        };
        Ok(HttpResponse {
            status: response.status(),
            etag: single("etag"),
            location: single("location"),
            content_encoding,
            body: response.into_reader(),
        })
    }
}

fn network_error(error: &(dyn Error + 'static)) -> ProtocolError {
    if let Some(io) = error.downcast_ref::<io::Error>() {
        if matches!(
            io.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ) {
            return ProtocolError::Timeout;
        }
        if let Some(source) = io.get_ref() {
            return network_error(source);
        }
    }
    if let Some(rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented) =
        error.downcast_ref::<rustls::Error>()
    {
        return ProtocolError::Certificate;
    }
    error.source().map_or(ProtocolError::Network, network_error)
}

#[derive(Debug, Eq, PartialEq)]
pub enum IndexResponse {
    Modified {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
    NotModified,
}

pub fn fetch_index(
    transport: &dyn HttpTransport,
    address: &IndexUrl,
    etag: Option<&str>,
) -> Result<IndexResponse, ProtocolError> {
    let response = transport.get(address.url(), etag.filter(|tag| valid_etag(tag)))?;
    if response.status == 304 {
        return Ok(IndexResponse::NotModified);
    }
    check_body(&response)?;
    let mut bytes = Vec::new();
    bounded_copy(
        response.body,
        &mut bytes,
        MAX_INDEX_BYTES,
        ProtocolError::IndexTooLarge,
        &|| false,
    )?;
    Ok(IndexResponse::Modified {
        bytes,
        etag: response.etag.filter(|tag| valid_etag(tag)),
    })
}

/// Stream at most the selected entry's length into its caller-owned temporary file.
/// The caller checks the exact length and both digests before showing the preview.
pub fn stream_artifact(
    transport: &dyn HttpTransport,
    artifact: &Artifact,
    max: usize,
    output: &mut impl Write,
) -> Result<usize, ProtocolError> {
    stream_artifact_cancellable(transport, artifact, max, output, &|| false)
}

pub(crate) fn stream_artifact_cancellable(
    transport: &dyn HttpTransport,
    artifact: &Artifact,
    max: usize,
    output: &mut impl Write,
    cancelled: &dyn Fn() -> bool,
) -> Result<usize, ProtocolError> {
    check_cancelled(cancelled)?;
    let mut response = transport.get(artifact.url(), None)?;
    check_cancelled(cancelled)?;
    if artifact.release && matches!(response.status, 301 | 302 | 303 | 307 | 308) {
        let location = response
            .location
            .as_deref()
            .and_then(strict_https)
            .filter(|url| url.host_str() == Some(RELEASE_CDN) && url.port().is_none())
            .ok_or(ProtocolError::InvalidRedirect)?;
        drop(response);
        response = transport.get(&location, None)?;
    }
    check_body(&response)?;
    bounded_copy(
        response.body,
        output,
        max.min(MAX_PACKAGE_BYTES),
        ProtocolError::ArtifactTooLarge,
        cancelled,
    )
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), ProtocolError> {
    if cancelled() {
        Err(ProtocolError::Cancelled)
    } else {
        Ok(())
    }
}

fn check_body(response: &HttpResponse) -> Result<(), ProtocolError> {
    match response.status {
        200 => {}
        300..=399 if response.status != 304 => return Err(ProtocolError::UnexpectedRedirect),
        other => return Err(ProtocolError::HttpStatus(other)),
    }
    if response
        .content_encoding
        .as_ref()
        .is_some_and(|encoding| !encoding.eq_ignore_ascii_case("identity"))
    {
        return Err(ProtocolError::InvalidContentEncoding);
    }
    Ok(())
}

fn valid_etag(value: &str) -> bool {
    if value.len() > MAX_ETAG_BYTES {
        return false;
    }
    let tag = value.strip_prefix("W/").unwrap_or(value);
    tag.strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .is_some_and(|inner| {
            inner
                .bytes()
                .all(|b| matches!(b, b'!' | b'#'..=b'~' | 0x80..=0xff))
        })
}

fn bounded_copy(
    mut reader: impl Read,
    writer: &mut impl Write,
    max: usize,
    overflow: ProtocolError,
    cancelled: &dyn Fn() -> bool,
) -> Result<usize, ProtocolError> {
    let mut buffer = [0; 8192];
    let mut count = 0;
    loop {
        check_cancelled(cancelled)?;
        let read_limit = (max + 1 - count).min(buffer.len());
        let len = match reader.read(&mut buffer[..read_limit]) {
            Ok(0) => return Ok(count),
            Ok(len) => len,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(network_error(&error)),
        };
        check_cancelled(cancelled)?;
        count += len;
        if count > max {
            return Err(overflow);
        }
        writer
            .write_all(&buffer[..len])
            .map_err(|_| ProtocolError::Io)?;
    }
}
