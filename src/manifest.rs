//! Loads Sony JSON manifests, or builds a one-piece manifest for a direct PKG.

use crate::urls;
use anyhow::{Context, Result, bail};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, Method, Response, StatusCode, header};
use serde_json::{Map, Value};
use std::time::Duration;
use url::Url;

#[derive(Clone, Debug)]
pub struct Piece {
    pub index: usize,
    pub url: Url,
    pub offset: u64,
    pub len: u64,
    /// Uppercase hexadecimal, as in the resume-state fingerprint.
    pub hash: Option<String>,
    pub ranges: bool,
}

#[derive(Debug)]
pub struct Manifest {
    pub source: Url,
    pub size: u64,
    pub pieces: Vec<Piece>,
}

struct Probe {
    len: Option<u64>,
    ranges: bool,
}

pub async fn load(http: &Client, source: &Url) -> Result<Manifest> {
    if let Some(reason) = urls::rejection(source) {
        bail!(reason);
    }
    let Some(manifest_url) = urls::manifest_url(source) else {
        let probe = probe(http, source).await?;
        let len = probe.len.context("Unable to determine the direct package size.")?;
        let piece = Piece { index: 0, url: source.clone(), offset: 0, len, hash: None, ranges: probe.ranges };
        return Ok(Manifest { source: source.clone(), size: len, pieces: vec![piece] });
    };

    let response = ensure_success(http.get(manifest_url.clone()).send().await?).await?;
    let body = response.bytes().await?;
    let root: Value = serde_json::from_slice(&body).context("The package manifest is not valid JSON")?;
    let root = root.as_object().context("The package manifest root is not a JSON object.")?;
    let items = get(root, "pieces")
        .and_then(Value::as_array)
        .context("The package manifest does not contain a valid 'pieces' array.")?;
    if items.is_empty() {
        bail!("The package manifest contains no pieces.");
    }

    let mut drafts = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item = item.as_object().with_context(|| format!("Manifest piece {index} is not an object."))?;
        let url = ["url", "downloadUrl", "href"]
            .iter()
            .find_map(|key| get(item, key)?.as_str())
            .with_context(|| format!("Manifest piece {index} has no URL."))?;
        let url = manifest_url
            .join(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .with_context(|| format!("Manifest piece {index} contains an invalid URL."))?;
        let len = number(item, &["fileSize", "size", "length", "pieceSize", "downloadSize"]);
        let offset = number(item, &["fileOffset", "offset", "startOffset", "start"]);
        let hash = ["hashValue", "hash", "digest"]
            .iter()
            .find_map(|key| get(item, key)?.as_str())
            .map(normalize_hash)
            .filter(|hash| !hash.is_empty());
        drafts.push((index, url, offset, len, hash));
    }

    let urls: Vec<Url> = drafts.iter().map(|draft| draft.1.clone()).collect();
    let probes: Vec<Probe> = stream::iter(urls.into_iter().map(|url| async move { probe(http, &url).await }))
        .buffered(8)
        .try_collect()
        .await?;

    let mut end = 0u64;
    let mut pieces = Vec::with_capacity(drafts.len());
    for ((index, url, offset, len, hash), probe) in drafts.into_iter().zip(probes) {
        let len = len
            .or(probe.len)
            .filter(|len| *len > 0)
            .with_context(|| format!("Unable to determine the length of piece {index}."))?;
        let offset = offset.unwrap_or(end);
        end = end.max(offset.checked_add(len).context("Manifest piece offsets overflow.")?);
        pieces.push(Piece { index, url, offset, len, hash, ranges: probe.ranges });
    }

    let size =
        number(root, &["originalFileSize", "fileSize", "size"]).filter(|size| *size > 0).unwrap_or(end);
    if end > size {
        bail!("Manifest pieces extend to {end} bytes, beyond originalFileSize {size}.");
    }
    Ok(Manifest { source: manifest_url, size, pieces })
}

/// Finds the size of a resource and whether it accepts byte ranges.
async fn probe(http: &Client, url: &Url) -> Result<Probe> {
    // One transient error must not discard a manifest with hundreds of pieces.
    for delay in [1, 2] {
        if let Ok(probe) = probe_once(http, url).await {
            return Ok(probe);
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
    probe_once(http, url).await
}

async fn probe_once(http: &Client, url: &Url) -> Result<Probe> {
    // Some endpoints reject HEAD, so any failure falls through to a one-byte GET.
    let head =
        http.request(Method::HEAD, url.clone()).header(header::ACCEPT_ENCODING, "identity").send().await;
    let mut head_len = None;
    if let Ok(response) = head
        && response.status().is_success()
    {
        head_len = header_u64(&response, header::CONTENT_LENGTH).filter(|len| *len > 0);
        let ranges = response.headers().get(header::ACCEPT_RANGES).is_some_and(|v| v == "bytes");
        if head_len.is_some() && ranges {
            return Ok(Probe { len: head_len, ranges });
        }
    }

    let response = http
        .get(url.clone())
        .header(header::ACCEPT_ENCODING, "identity")
        .header(header::RANGE, "bytes=0-0")
        .send()
        .await?;
    let response = ensure_success(response).await?;
    if response.status() == StatusCode::PARTIAL_CONTENT
        && let Some((_, _, Some(total))) = content_range(&response)
    {
        return Ok(Probe { len: Some(total), ranges: true });
    }
    let len = head_len.or_else(|| header_u64(&response, header::CONTENT_LENGTH)).filter(|len| *len > 0);
    Ok(Probe { len, ranges: false })
}

fn header_u64(response: &Response, name: header::HeaderName) -> Option<u64> {
    response.headers().get(name)?.to_str().ok()?.trim().parse().ok()
}

/// Parses `Content-Range: bytes <from>-<to>/<total|*>`.
pub fn content_range(response: &Response) -> Option<(u64, u64, Option<u64>)> {
    let value = response.headers().get(header::CONTENT_RANGE)?.to_str().ok()?;
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (from, to) = range.split_once('-')?;
    Some((from.trim().parse().ok()?, to.trim().parse().ok()?, total.trim().parse().ok()))
}

pub async fn ensure_success(response: Response) -> Result<Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let url = response.url().clone();
    let body = response.text().await.unwrap_or_default();
    let body: String = body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    if body.is_empty() {
        bail!("HTTP {status} for {url}");
    }
    bail!("HTTP {status} for {url}. Response: {body}");
}

fn get<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    object.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value)
}

fn number(object: &Map<String, Value>, names: &[&str]) -> Option<u64> {
    names.iter().find_map(|name| match get(object, name)? {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    })
}

fn normalize_hash(value: &str) -> String {
    let value = value.trim();
    value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")).unwrap_or(value).to_ascii_uppercase()
}
