//! VS Code extension management: Open VSX search/install, local `.vsix`
//! install, enable/disable, and uninstall of Kizra-managed extensions.
//!
//! Only Open VSX is used as a remote source. The Microsoft Marketplace is
//! deliberately not supported because its terms do not allow third-party
//! clients to download extensions from it.
//!
//! Remote installs write only under [`managed_root`], which is one of the
//! discovery roots in `crate::vscode`. Uninstall refuses to touch anything
//! outside that root, so extensions in directories pointed to by
//! `KIZRA_VSCODE_EXTENSIONS_DIR` cannot be uninstalled from here.

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail};
use futures::{AsyncReadExt as _, io::BufReader};
use gpui::{App, AppContext as _};
use http_client::{AsyncBody, Builder, HttpClientWithUrl, HttpRequestExt as _, RedirectPolicy};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::config;
use crate::vscode;

const OPENVSX_BASE: &str = "https://open-vsx.org";
const MAX_SEARCH_BYTES: usize = 2 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
const SHORT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
const MAX_SHA256_BYTES: usize = 4096;
pub const MAX_VSIX_BYTES: usize = 100 * 1024 * 1024;
const MAX_PACKAGE_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_NAME_CHARS: usize = 128;
const MAX_DESCRIPTION_CHARS: usize = 280;

static INSTALL_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// One extension as returned by the Open VSX search/detail APIs.
#[derive(Clone, Debug)]
pub struct OpenVsxExtension {
    /// `<namespace>.<name>`, lowercased.
    pub id: String,
    pub namespace: String,
    pub name: String,
    pub display_name: String,
    pub description: Option<String>,
    pub version: String,
    pub download_count: u64,
    pub verified: bool,
    pub download_url: String,
    /// URL of the `<hex>  <filename>` sha256 file; empty when unknown.
    pub sha256_url: String,
}

/// Caps applied while validating and extracting a `.vsix` archive.
#[derive(Clone, Copy, Debug)]
pub struct InstallLimits {
    pub max_entries: usize,
    pub max_total_bytes: u64,
}

impl Default for InstallLimits {
    fn default() -> Self {
        Self {
            max_entries: 20_000,
            max_total_bytes: 500 * 1024 * 1024,
        }
    }
}

/// Identity of an extension read from its `extension/package.json` manifest.
#[derive(Clone, Debug)]
pub struct InstalledManifest {
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub dir: PathBuf,
}

/// A discovered extension as shown by the settings page.
#[derive(Clone, Debug)]
pub struct InstalledExtension {
    pub id: String,
    pub display_name: String,
    pub version: Option<String>,
    pub dir: PathBuf,
    /// `true` when the extension lives under [`managed_root`] and Kizra may
    /// uninstall it. Enable/disable applies in Kizra for any extension.
    pub managed: bool,
    pub enabled: bool,
}

/// One installed extension as a display row on the native Extensions page:
/// the labels are resolved here so both surfaces render the same text.
#[derive(Clone, Debug)]
pub struct InstalledExtensionRow {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    /// `Kizra-managed` for extensions in Kizra's own store, else
    /// `External path` for directories pointed to by
    /// `KIZRA_VSCODE_EXTENSIONS_DIR`.
    pub badge_label: &'static str,
    pub managed: bool,
    pub enabled: bool,
    /// Folder the extension was discovered in, for detail views.
    pub dir: PathBuf,
    /// Enable/Disable button label, offered for every row: the backend
    /// honors enable/disable for any extension id. Only uninstall is
    /// managed-only.
    pub toggle_label: Option<&'static str>,
}

/// Maps one discovered extension to its native Extensions page row.
pub fn installed_extension_row(extension: InstalledExtension) -> InstalledExtensionRow {
    let title = if extension.display_name.trim().is_empty() {
        extension.id.clone()
    } else {
        extension.display_name.clone()
    };
    let subtitle = match extension.version.as_deref().map(str::trim) {
        Some(version) if !version.is_empty() => format!("{} · {version}", extension.id),
        _ => extension.id.clone(),
    };
    InstalledExtensionRow {
        toggle_label: Some(if extension.enabled {
            "Disable"
        } else {
            "Enable"
        }),
        badge_label: if extension.managed {
            "Kizra-managed"
        } else {
            "External path"
        },
        id: extension.id,
        title,
        subtitle,
        dir: extension.dir,
        managed: extension.managed,
        enabled: extension.enabled,
    }
}

/// Maps every discovered extension to its native Extensions page row.
pub fn installed_extension_rows(extensions: Vec<InstalledExtension>) -> Vec<InstalledExtensionRow> {
    extensions
        .into_iter()
        .map(installed_extension_row)
        .collect()
}

/// The extension gate is the VS Code Extension Host row on the Kizra page;
/// this module adds per-extension management on top of it.
pub fn enabled(cx: &App) -> bool {
    vscode::enabled(cx)
}

/// The directory Kizra installs extensions into. Keep in sync with the
/// managed root pushed by `crate::vscode::extension_roots`.
pub fn managed_root() -> PathBuf {
    paths::extensions_dir().join("vscode")
}

/// The shared HTTP client. Public so async callers (which hold an
/// `AsyncApp`, not an `&App`) can extract it synchronously inside
/// `AsyncApp::update` and pass it to the `*_with_client` entry points.
pub fn http_client(cx: &App) -> std::sync::Arc<HttpClientWithUrl> {
    workspace::AppState::global(cx).client.http_client()
}

fn percent_encode_query(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn valid_id_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= MAX_NAME_CHARS
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Validates a `<namespace>.<name>` extension id (exactly one dot).
fn validate_extension_id(id: &str) -> bool {
    let Some((namespace, name)) = id.split_once('.') else {
        return false;
    };
    !name.contains('.') && valid_id_part(namespace) && valid_id_part(name)
}

fn is_openvsx_https_url(url: &str) -> bool {
    url.strip_prefix("https://open-vsx.org/")
        .is_some_and(|rest| !rest.is_empty())
}

fn parse_openvsx_entry(value: &Value, download_url: Option<&str>) -> Option<OpenVsxExtension> {
    let namespace = value.get("namespace")?.as_str()?.trim();
    let name = value.get("name")?.as_str()?.trim();
    let version = value.get("version")?.as_str()?.trim();
    if version.is_empty() || version.len() > 64 {
        return None;
    }
    // Open VSX namespaces and names are [A-Za-z0-9-]; ids are lowercased so
    // they match the ids produced by VS Code extension discovery.
    if !valid_id_part(namespace) || !valid_id_part(name) {
        return None;
    }
    let files = value.get("files");
    let download_url = download_url.map(str::to_string).or_else(|| {
        files?
            .get("download")
            .and_then(Value::as_str)
            .map(str::to_string)
    })?;
    if !is_openvsx_https_url(&download_url) {
        return None;
    }
    let sha256_url = files
        .and_then(|files| files.get("sha256"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !sha256_url.is_empty() && !is_openvsx_https_url(&sha256_url) {
        return None;
    }
    let display_name = vscode::sanitize_label(
        value
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(name),
        MAX_NAME_CHARS,
    );
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .map(|text| vscode::sanitize_label(text.trim(), MAX_DESCRIPTION_CHARS))
        .filter(|text| !text.is_empty());
    Some(OpenVsxExtension {
        id: format!("{}.{}", namespace.to_lowercase(), name.to_lowercase()),
        namespace: namespace.to_string(),
        name: name.to_string(),
        display_name,
        description,
        version: version.to_string(),
        download_count: value
            .get("downloadCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        verified: value
            .get("verified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        download_url,
        sha256_url,
    })
}

/// Parses an Open VSX search response, skipping malformed entries.
pub fn parse_search_response(bytes: &[u8]) -> Result<Vec<OpenVsxExtension>> {
    let value: Value = serde_json::from_slice(bytes).context("parsing Open VSX search response")?;
    let Some(extensions) = value.get("extensions").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    Ok(extensions
        .iter()
        .filter_map(|entry| parse_openvsx_entry(entry, None))
        .collect())
}

/// Parses an Open VSX detail response, preferring `downloads.universal`.
pub fn parse_detail(value: &Value) -> Option<OpenVsxExtension> {
    let download_url = value
        .get("downloads")
        .and_then(|downloads| downloads.get("universal"))
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("files")
                .and_then(|files| files.get("download"))
                .and_then(Value::as_str)
        });
    // A present-but-invalid detail download URL must not silently fall back
    // to the search result URL: parse_openvsx_entry validates the host.
    parse_openvsx_entry(value, download_url)
}

/// Parses a `<hex>  <filename>` sha256 file body.
pub fn parse_sha256_file(text: &str) -> Option<String> {
    let token = text.split_whitespace().next()?;
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(token.to_lowercase())
}

async fn read_bounded_body(
    mut response: http_client::Response<AsyncBody>,
    max_bytes: usize,
    what: &str,
) -> Result<Vec<u8>> {
    let status = response.status();
    if !status.is_success() {
        bail!("{what} failed with HTTP {status}");
    }
    if let Some(length) = response
        .headers()
        .get(http_client::http::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        && length > max_bytes
    {
        bail!("{what} is too large ({length} bytes, limit {max_bytes})");
    }
    let mut body = response.body_mut();
    let mut contents = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = body
            .read(&mut chunk)
            .await
            .with_context(|| format!("reading {what}"))?;
        if read == 0 {
            break;
        }
        if contents.len() + read > max_bytes {
            bail!("{what} exceeds the {max_bytes}-byte limit");
        }
        contents.extend_from_slice(&chunk[..read]);
    }
    Ok(contents)
}

/// GETs an Open VSX URL with redirects followed only to open-vsx.org
/// itself (at most `MAX_REDIRECTS`), an overall request timeout, and a
/// bounded response body.
///
/// The redirect policy is pinned because the download URLs are validated
/// by host before fetching; following a redirect to any other host would
/// silently defeat that check. `timeout` bounds the whole fetch across
/// redirects: each hop's request timeout is the remaining budget. The
/// timeout rides the request-builder `RequestTimeout` extension, which
/// the reqwest client honors.
async fn get_validated(
    client: &std::sync::Arc<HttpClientWithUrl>,
    url: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
    what: &str,
) -> Result<Vec<u8>> {
    use http_client::HttpClient as _;
    if !is_openvsx_https_url(url) {
        bail!("refusing to fetch {what} from non-Open-VSX URL: {url}");
    }
    let mut current = url.to_string();
    let mut redirects = 0usize;
    let started = std::time::Instant::now();
    loop {
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .with_context(|| format!("{what} exceeded its overall timeout"))?;
        let request = Builder::new()
            .uri(current.as_str())
            .follow_redirects(RedirectPolicy::NoFollow)
            .timeout(remaining)
            .body(AsyncBody::empty())
            .with_context(|| format!("building {what} request"))?;
        let response = client
            .send(request)
            .await
            .with_context(|| format!("fetching {what}"))?;
        if !response.status().is_redirection() {
            return read_bounded_body(response, max_bytes, what).await;
        }
        if redirects >= MAX_REDIRECTS {
            bail!("{what} redirected too many times");
        }
        let location = response
            .headers()
            .get(http_client::http::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
            .context("redirect without a Location header")?;
        current = resolve_redirect(&current, &location)?;
        redirects += 1;
    }
}

fn resolve_redirect(current: &str, location: &str) -> Result<String> {
    let resolved = if location.starts_with("https://") {
        location.to_string()
    } else if let Some(path) = location.strip_prefix('/') {
        if path.starts_with('/') {
            bail!("unsupported protocol-relative redirect: {location}");
        }
        // Absolute-path redirect: same scheme+host as the current URL,
        // which is open-vsx.org by construction (validated before fetch).
        let scheme_len = "https://".len();
        let prefix_end = current[scheme_len..]
            .find('/')
            .map(|index| index + scheme_len)
            .context("current URL has no path")?;
        format!("{}{location}", &current[..prefix_end])
    } else {
        bail!("unsupported relative redirect: {location}");
    };
    if !is_openvsx_https_url(&resolved) {
        bail!("redirect to non-Open-VSX URL refused: {resolved}");
    }
    Ok(resolved)
}

/// Searches Open VSX for `query` (at most 30 results).
pub async fn search_openvsx(query: String, cx: &App) -> Result<Vec<OpenVsxExtension>> {
    search_openvsx_with_client(query, &http_client(cx)).await
}

/// Like [`search_openvsx`] but takes an already-extracted HTTP client, for
/// async callers that can only reach `&App` synchronously (see
/// [`http_client`]).
pub async fn search_openvsx_with_client(
    query: String,
    client: &std::sync::Arc<HttpClientWithUrl>,
) -> Result<Vec<OpenVsxExtension>> {
    let url = format!(
        "{OPENVSX_BASE}/api/-/search?query={}&size=30",
        percent_encode_query(&query)
    );
    let bytes = get_validated(
        client,
        &url,
        SHORT_REQUEST_TIMEOUT,
        MAX_SEARCH_BYTES,
        "Open VSX search",
    )
    .await?;
    parse_search_response(&bytes)
}

async fn fetch_openvsx_detail(
    client: &std::sync::Arc<HttpClientWithUrl>,
    namespace: &str,
    name: &str,
    version: &str,
) -> Result<Option<OpenVsxExtension>> {
    // Versioned detail URL pins the exact release from the search result,
    // so a later "latest" bump cannot change what gets installed.
    let url = format!(
        "{OPENVSX_BASE}/api/{}/{}/{}",
        percent_encode_query(namespace),
        percent_encode_query(name),
        percent_encode_query(version),
    );
    let bytes = get_validated(
        client,
        &url,
        SHORT_REQUEST_TIMEOUT,
        MAX_SEARCH_BYTES,
        "Open VSX detail",
    )
    .await?;
    let value: Value =
        serde_json::from_slice(&bytes).context("parsing Open VSX detail response")?;
    let detail = parse_detail(&value);
    match &detail {
        Some(detail) if detail.version != version => Err(anyhow::anyhow!(
            "Open VSX detail version mismatch (expected {version}, got {})",
            detail.version
        )),
        _ => Ok(detail),
    }
}

async fn download_vsix(client: &std::sync::Arc<HttpClientWithUrl>, url: &str) -> Result<Vec<u8>> {
    if !is_openvsx_https_url(url) {
        bail!("refusing to download extension from non-Open-VSX URL");
    }
    get_validated(
        client,
        url,
        DOWNLOAD_TIMEOUT,
        MAX_VSIX_BYTES,
        "extension download",
    )
    .await
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Downloads an Open VSX extension (verifying its sha256 when published),
/// validates it, and installs it under [`managed_root`].
pub async fn install_openvsx_extension(
    extension: &OpenVsxExtension,
    cx: &App,
) -> Result<InstalledManifest> {
    let executor = cx.background_executor().clone();
    install_openvsx_extension_with(
        extension,
        &http_client(cx),
        vscode::extension_source(cx),
        &executor,
    )
    .await
}

/// [`install_openvsx_extension`] with the app-derived inputs pre-extracted,
/// for async callers that can only reach `&App` synchronously (see
/// [`http_client`]). The archive work runs on `executor`.
pub async fn install_openvsx_extension_with(
    extension: &OpenVsxExtension,
    client: &std::sync::Arc<HttpClientWithUrl>,
    source: &str,
    executor: &gpui::BackgroundExecutor,
) -> Result<InstalledManifest> {
    if source != "openvsx" {
        bail!("Open VSX installs require the extension source to be Local + Open VSX");
    }
    let client = client.clone();
    // A failed detail fetch falls back to the search result URLs, which
    // already embed the pinned version; the checksum below still gates
    // the download either way.
    let detail = match fetch_openvsx_detail(
        &client,
        &extension.namespace,
        &extension.name,
        &extension.version,
    )
    .await
    {
        Ok(detail) => detail,
        Err(error) => {
            log::warn!(
                "kizra-fork: Open VSX detail fetch failed for {}, using search result: {error}",
                extension.id
            );
            None
        }
    };
    let download_url = detail
        .as_ref()
        .map(|detail| detail.download_url.as_str())
        .unwrap_or(&extension.download_url);
    let sha256_url = detail
        .as_ref()
        .filter(|detail| !detail.sha256_url.is_empty())
        .map(|detail| detail.sha256_url.as_str())
        .unwrap_or(&extension.sha256_url);
    if sha256_url.is_empty() {
        bail!(
            "extension {} has no published checksum; refusing to install",
            extension.id
        );
    }
    let bytes = download_vsix(&client, download_url).await?;
    let text_bytes = get_validated(
        &client,
        sha256_url,
        SHORT_REQUEST_TIMEOUT,
        MAX_SHA256_BYTES,
        "extension checksum",
    )
    .await?;
    let text = String::from_utf8_lossy(&text_bytes);
    let expected = parse_sha256_file(&text).context("parsing extension checksum from Open VSX")?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        bail!("extension checksum mismatch (expected {expected}, got {actual})");
    }
    let expected = (extension.id.clone(), extension.version.clone());
    let dest_parent = managed_root();
    let limits = InstallLimits::default();
    executor
        .spawn(
            async move { install_vsix_bytes(bytes, &dest_parent, Some(expected), &limits).await },
        )
        .await
}

/// Installs a local `.vsix` file under [`managed_root`], taking the
/// extension id from its manifest. The file read and archive work run on
/// the background executor; when the extension host is off, installs are
/// refused (enable/disable/uninstall stay available as cleanup paths).
pub async fn install_local_vsix(path: &Path, cx: &App) -> Result<InstalledManifest> {
    let executor = cx.background_executor().clone();
    install_local_vsix_with(path, vscode::extension_source(cx), &executor).await
}

/// [`install_local_vsix`] with the app-derived inputs pre-extracted, for
/// async callers that can only reach `&App` synchronously (see
/// [`http_client`]). The file read and archive work run on `executor`.
pub async fn install_local_vsix_with(
    path: &Path,
    source: &str,
    executor: &gpui::BackgroundExecutor,
) -> Result<InstalledManifest> {
    if source == "off" {
        bail!("installing extensions requires the VS Code Extension Host to be on");
    }
    let path = path.to_path_buf();
    let dest_parent = managed_root();
    let limits = InstallLimits::default();
    executor
        .spawn(async move {
            use std::io::Read as _;
            // Metadata first: opening a FIFO (or device) would block before
            // any size check could reject it.
            let metadata =
                std::fs::metadata(&path).with_context(|| format!("reading {}", path.display()))?;
            if !metadata.is_file() {
                bail!("{} is not a file", path.display());
            }
            let mut file = std::fs::File::open(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let mut bytes = Vec::new();
            file.take(MAX_VSIX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .with_context(|| format!("reading {}", path.display()))?;
            if bytes.len() > MAX_VSIX_BYTES {
                bail!("{} exceeds the {MAX_VSIX_BYTES}-byte limit", path.display());
            }
            install_vsix_bytes(bytes, &dest_parent, None, &limits).await
        })
        .await
}

/// Validates one zip entry name and returns the path relative to the
/// extracted `extension/` prefix, or `None` for entries outside it.
///
/// Absolute names, backslashes, drive prefixes, and any `..` component are
/// rejected; every entry is validated even when it will be ignored, so a
/// hostile archive cannot smuggle traversal past the prefix filter.
fn validate_entry_name(filename: &str) -> Result<Option<PathBuf>> {
    if filename.starts_with('/') || filename.starts_with('\\') {
        bail!("zip entry has an absolute path: {filename}");
    }
    let bytes = filename.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        bail!("zip entry has a drive-prefixed path: {filename}");
    }
    if filename.contains('\\') {
        bail!("zip entry contains a backslash: {filename}");
    }
    let mut components: Vec<&str> = Vec::new();
    for component in filename.split('/') {
        match component {
            "" | "." => {}
            ".." => bail!("zip entry escapes the install directory: {filename}"),
            other => components.push(other),
        }
    }
    if components.first() != Some(&"extension") {
        return Ok(None);
    }
    let mut relative = PathBuf::new();
    for component in &components[1..] {
        relative.push(component);
    }
    Ok(Some(relative))
}

/// Dedup key for a zip entry: the same normalization `validate_entry_name`
/// performs (empty and `.` components dropped), joined with `/` and
/// lowercased, so `./extension/Out.js` and `extension/out.js` collide.
fn normalized_dedup_key(filename: &str) -> String {
    filename
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect::<Vec<_>>()
        .join("/")
        .to_lowercase()
}

fn validate_entry_mode(filename: &str, unix_mode: Option<u16>) -> Result<()> {
    let Some(mode) = unix_mode else {
        return Ok(());
    };
    // Reject symlinks and special files outright: extracted extensions must
    // never be able to point outside the managed root.
    match u32::from(mode) & 0o170_000 {
        0o120_000 => bail!("zip entry is a symlink: {filename}"),
        0o010_000 | 0o020_000 | 0o060_000 | 0o140_000 => {
            bail!("zip entry is a special file: {filename}")
        }
        _ => Ok(()),
    }
}

fn read_manifest(temp_dir: &Path) -> Result<(String, String, String)> {
    let manifest_path = temp_dir.join("package.json");
    let metadata = std::fs::metadata(&manifest_path)
        .context("extension archive has no extension/package.json")?;
    if metadata.len() > MAX_PACKAGE_JSON_BYTES {
        bail!("extension/package.json is too large");
    }
    let contents =
        std::fs::read_to_string(&manifest_path).context("reading extension/package.json")?;
    let value: Value = serde_json::from_str(&contents).context("parsing extension/package.json")?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .context("extension/package.json has no name")?;
    let version = value
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .context("extension/package.json has no version")?;
    if !valid_id_part(name) {
        bail!("extension/package.json has an invalid name: {name}");
    }
    let publisher = value
        .get("publisher")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if let Some(publisher) = publisher
        && !valid_id_part(publisher)
    {
        bail!("extension/package.json has an invalid publisher: {publisher}");
    }
    let id = match publisher {
        Some(publisher) => format!("{}.{}", publisher.to_lowercase(), name.to_lowercase()),
        None => name.to_lowercase(),
    };
    let display_name = vscode::sanitize_label(
        value
            .get("displayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(name),
        MAX_NAME_CHARS,
    );
    Ok((id, display_name, version.to_string()))
}

fn validate_version_for_dir(version: &str) -> Result<()> {
    if version.is_empty()
        || version.len() > 64
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'))
    {
        bail!("extension version cannot be used as a directory name: {version}");
    }
    Ok(())
}

/// RAII guard for a temporary install directory: dropping it removes the
/// tree unless disarmed (after a successful rename consumed it).
struct TempInstallDir {
    path: PathBuf,
    armed: bool,
}

impl TempInstallDir {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempInstallDir {
    fn drop(&mut self) {
        if self.armed {
            cleanup_temp_dir(&self.path);
        }
    }
}

fn cleanup_temp_dir(path: &Path) {
    if let Err(error) = std::fs::remove_dir_all(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!(
            "kizra-fork: failed to remove temporary install dir {}: {error}",
            path.display()
        );
    }
}

/// Validates a `.vsix` archive held in memory and installs it under
/// `dest_parent` as `<id>-<version>`. When `expected` is set (remote
/// installs) the manifest id and version must match it exactly.
///
/// All entries are validated before anything is written; extraction goes to
/// a temporary sibling directory and is swapped into place with rename, so
/// a failed install never leaves a half-written extension behind. Reinstall
/// of the same id+version swaps the old directory out and restores it if
/// the swap fails.
pub async fn install_vsix_bytes(
    bytes: Vec<u8>,
    dest_parent: &Path,
    expected: Option<(String, String)>,
    limits: &InstallLimits,
) -> Result<InstalledManifest> {
    use async_zip::base::read::seek::ZipFileReader;

    std::fs::create_dir_all(dest_parent)
        .with_context(|| format!("creating {}", dest_parent.display()))?;
    let mut reader = ZipFileReader::new(BufReader::new(smol::io::Cursor::new(bytes)))
        .await
        .context("reading extension archive")?;
    let entries = reader.file().entries().to_vec();
    if entries.len() > limits.max_entries {
        bail!(
            "extension archive has too many entries ({} > {})",
            entries.len(),
            limits.max_entries
        );
    }

    // First pass: validate every entry before writing anything.
    let mut planned: Vec<Option<PathBuf>> = Vec::with_capacity(entries.len());
    let mut seen_names: HashSet<String> = HashSet::new();
    for entry in &entries {
        let filename = entry
            .filename()
            .as_str()
            .context("zip entry file name is not valid UTF-8")?;
        if !seen_names.insert(normalized_dedup_key(filename)) {
            bail!("duplicate zip entry: {filename}");
        }
        validate_entry_mode(filename, entry.unix_permissions())?;
        planned.push(validate_entry_name(filename)?);
    }

    let counter = INSTALL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = dest_parent.join(format!(
        ".install-{}-{counter}",
        expected
            .as_ref()
            .map(|(id, _)| id.as_str())
            .unwrap_or("extension")
            .replace('/', "-")
    ));
    cleanup_temp_dir(&temp_path);
    std::fs::create_dir_all(&temp_path)
        .with_context(|| format!("creating {}", temp_path.display()))?;
    // From here on, every early return drops the guard and removes the
    // temp tree; the success paths disarm it after the rename consumed it.
    let mut temp_dir = TempInstallDir::new(temp_path);

    extract_entries(&mut reader, &entries, &planned, &temp_dir.path, limits).await?;

    let (id, display_name, version) = read_manifest(&temp_dir.path)?;
    if let Some((expected_id, expected_version)) = &expected {
        if id != expected_id.to_lowercase() {
            bail!("extension id mismatch (expected {expected_id}, archive contains {id})");
        }
        if version != *expected_version {
            bail!(
                "extension version mismatch (expected {expected_version}, archive contains {version})"
            );
        }
    }
    validate_version_for_dir(&version)?;

    let final_dir = dest_parent.join(format!("{id}-{version}"));
    if final_dir.exists() {
        let trash_path = dest_parent.join(format!(".trash-{counter}"));
        cleanup_temp_dir(&trash_path);
        let mut trash_dir = TempInstallDir::new(trash_path.clone());
        std::fs::rename(&final_dir, &trash_path)
            .with_context(|| format!("moving existing {}", final_dir.display()))?;
        if let Err(error) = std::fs::rename(&temp_dir.path, &final_dir) {
            // Restore the previous install before reporting the failure;
            // the temp guard removes the rejected new tree on drop.
            if let Err(restore_error) = std::fs::rename(&trash_path, &final_dir) {
                log::warn!(
                    "kizra-fork: failed to restore {} after failed install swap: {restore_error}",
                    final_dir.display()
                );
                // Leave the displaced previous install in place for manual
                // recovery instead of letting the guard delete it.
                trash_dir.disarm();
                return Err(error).with_context(|| {
                    format!(
                        "installing {} (previous install left in {})",
                        final_dir.display(),
                        trash_path.display()
                    )
                });
            }
            trash_dir.disarm();
            return Err(error).with_context(|| format!("installing {}", final_dir.display()));
        }
        temp_dir.disarm();
        cleanup_temp_dir(&trash_path);
        trash_dir.disarm();
    } else {
        std::fs::rename(&temp_dir.path, &final_dir)
            .with_context(|| format!("installing {}", final_dir.display()))?;
        temp_dir.disarm();
    }

    Ok(InstalledManifest {
        id,
        display_name,
        version,
        dir: final_dir,
    })
}

async fn extract_entries<R>(
    reader: &mut async_zip::base::read::seek::ZipFileReader<R>,
    entries: &[async_zip::StoredZipEntry],
    planned: &[Option<PathBuf>],
    temp_dir: &Path,
    limits: &InstallLimits,
) -> Result<()>
where
    R: futures::AsyncRead + futures::AsyncSeek + futures::AsyncBufRead + Unpin,
{
    let mut total_bytes: u64 = 0;
    for (index, (entry, relative)) in entries.iter().zip(planned.iter()).enumerate() {
        let Some(relative) = relative else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        // `relative` was built only from validated Normal components, so it
        // cannot escape temp_dir by construction.
        let target = temp_dir.join(relative);
        let is_dir = entry.dir().context("reading zip entry metadata")?;
        if is_dir {
            std::fs::create_dir_all(&target)
                .with_context(|| format!("creating {}", target.display()))?;
            continue;
        }
        let parent = target
            .parent()
            .context("zip entry has no parent directory")?;
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
        let mut file = std::fs::File::create(&target)
            .with_context(|| format!("creating {}", target.display()))?;
        let mut entry_reader = reader
            .reader_with_entry(index)
            .await
            .context("reading zip entry")?;
        let mut chunk = [0u8; 8192];
        loop {
            let read = entry_reader
                .read(&mut chunk)
                .await
                .context("reading zip entry contents")?;
            if read == 0 {
                break;
            }
            total_bytes += read as u64;
            if total_bytes > limits.max_total_bytes {
                bail!(
                    "extension archive extracts to more than {} bytes",
                    limits.max_total_bytes
                );
            }
            file.write_all(&chunk[..read])
                .with_context(|| format!("writing {}", target.display()))?;
        }
    }
    Ok(())
}

fn canonical_or_self(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Lists every discovered VS Code extension with its managed/enabled state.
pub fn installed_extensions(cx: &App) -> Vec<InstalledExtension> {
    let disabled: HashSet<String> = config::get_string_list(vscode::DISABLED_EXTENSIONS_KEY, cx)
        .into_iter()
        .collect();
    let managed = managed_root();
    let managed_canonical = canonical_or_self(&managed);
    vscode::discover_extensions()
        .into_iter()
        .map(|extension| {
            let dir_canonical = canonical_or_self(&extension.dir);
            InstalledExtension {
                enabled: !disabled.contains(&extension.id),
                managed: dir_canonical.starts_with(&managed_canonical),
                id: extension.id,
                display_name: extension.display_name,
                version: extension.version,
                dir: extension.dir,
            }
        })
        .collect()
}

/// The persisted list of disabled extension ids.
pub fn disabled_ids(cx: &App) -> Vec<String> {
    config::get_string_list(vscode::DISABLED_EXTENSIONS_KEY, cx)
}

/// Enables or disables one extension by updating the persisted disabled list
/// and refreshing the command catalog.
pub fn set_enabled(id: &str, enabled_value: bool, cx: &mut App) -> bool {
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        log::warn!("kizra-fork: refusing to change state of invalid extension id: {id}");
        return false;
    }
    let mut disabled = disabled_ids(cx);
    let id = id.to_lowercase();
    if enabled_value {
        disabled.retain(|existing| existing != &id);
    } else if !disabled.contains(&id) {
        disabled.push(id);
    }
    if !config::set_string_list(vscode::DISABLED_EXTENSIONS_KEY, &disabled, cx) {
        log::warn!("kizra-fork: failed to persist disabled extensions list");
        config::notify_save_error(cx);
        return false;
    }
    vscode::invalidate_catalog(cx);
    cx.refresh_windows();
    true
}

/// Uninstalls every Kizra-managed version of an extension: scans the
/// managed root, matches each directory's manifest id (lowercased) against
/// `id`, and removes all matches after a canonical-prefix check per
/// directory. Returns the number of directories removed. Refuses when no
/// managed version exists (external/VS Code-managed installs are never
/// touched). Also allowed while the extension host is off, as a cleanup
/// path.
pub fn uninstall(id: &str, cx: &mut App) -> std::result::Result<usize, String> {
    let target = id.to_lowercase();
    let managed_canonical = managed_root()
        .canonicalize()
        .map_err(|error| format!("cannot resolve managed extensions dir: {error}"))?;
    let entries = std::fs::read_dir(&managed_canonical)
        .map_err(|error| format!("cannot read managed extensions dir: {error}"))?;
    let mut matched: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let dir = entry.path();
        // Skip in-flight install temp/trash directories (and any other
        // dot-directories), matching discovery's dot-dir skip.
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with('.'))
        {
            continue;
        }
        let Ok(dir_canonical) = dir.canonicalize() else {
            continue;
        };
        if dir_canonical == managed_canonical || !dir_canonical.starts_with(&managed_canonical) {
            continue;
        }
        let Ok((manifest_id, _, _)) = read_manifest(&dir) else {
            continue;
        };
        if manifest_id.to_lowercase() == target {
            matched.push(dir);
        }
    }
    if matched.is_empty() {
        return Err(format!(
            "extension {id} is not installed as a Kizra-managed extension"
        ));
    }
    let total = matched.len();
    // Best-effort: ask live persistent hosts to deactivate this extension
    // before its files go away. The request is spawned detached (the JS
    // module is already loaded, so removal proceeding in parallel is
    // safe); `invalidate_catalog` below reconciles host snapshots after.
    crate::bridge::deactivate_extension_now(&target, cx);
    let mut removed = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for dir in &matched {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => removed += 1,
            Err(error) => {
                log::warn!(
                    "kizra-fork: failed to remove {} while uninstalling {id}: {error}",
                    dir.display()
                );
                failures.push(format!("{}: {error}", dir.display()));
            }
        }
    }
    if removed > 0 {
        // Some versions are gone; keep the persisted state consistent
        // even though the result below reports the partial failure.
        let mut disabled = disabled_ids(cx);
        let before = disabled.len();
        disabled.retain(|existing| existing.to_lowercase() != target);
        if disabled.len() != before
            && !config::set_string_list(vscode::DISABLED_EXTENSIONS_KEY, &disabled, cx)
        {
            log::warn!("kizra-fork: failed to persist disabled extensions list after uninstall");
        }
        vscode::invalidate_catalog(cx);
        cx.refresh_windows();
    }
    if failures.is_empty() {
        Ok(removed)
    } else {
        Err(format!(
            "removed {removed} of {total} install dirs for {id}; failures: {}",
            failures.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_zip::base::write::ZipFileWriter;
    use async_zip::{Compression, ZipEntryBuilder};
    use futures::AsyncWriteExt as _;
    use smol::io::Cursor;

    #[test]
    fn test_parse_search_response_skips_wrong_host_and_missing_fields() {
        let fixture = r#"{"extensions":[
            {"namespace":"ms-python","name":"python","displayName":"Python","description":"Linting","version":"2024.0.0","downloadCount":100,"verified":true,"files":{"download":"https://open-vsx.org/api/ms-python/python/2024.0.0/file/ms-python.python-2024.0.0.vsix","sha256":"https://open-vsx.org/api/ms-python/python/2024.0.0/file/ms-python.python-2024.0.0.vsix.sha256"}},
            {"namespace":"dbaeumer","name":"vscode-eslint","displayName":"ESLint","version":"3.0.0","downloadCount":50,"verified":false,"files":{"download":"https://open-vsx.org/api/dbaeumer/vscode-eslint/3.0.0/file/x.vsix","sha256":"https://open-vsx.org/api/dbaeumer/vscode-eslint/3.0.0/file/x.vsix.sha256"}},
            {"namespace":"evil","name":"bad","version":"1.0.0","files":{"download":"https://example.com/evil.vsix","sha256":"https://open-vsx.org/x.sha256"}},
            {"namespace":"noversion","name":"bad","files":{"download":"https://open-vsx.org/x.vsix"}}
        ],"totalSize":4,"offset":0}"#;
        let parsed = parse_search_response(fixture.as_bytes()).expect("valid response");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "ms-python.python");
        assert!(parsed[0].verified);
        assert_eq!(parsed[0].download_count, 100);
        assert_eq!(parsed[1].id, "dbaeumer.vscode-eslint");
        assert_eq!(parsed[1].description, None);
    }

    #[test]
    fn test_parse_detail_prefers_universal_download() {
        let value = serde_json::json!({
            "namespace":"redhat","name":"java","displayName":"Java","version":"1.0.0",
            "downloads":{"universal":"https://open-vsx.org/api/redhat/java/universal.vsix"},
            "files":{"download":"https://open-vsx.org/api/redhat/java/file.vsix","sha256":"https://open-vsx.org/api/redhat/java/file.vsix.sha256"}
        });
        let parsed = parse_detail(&value).expect("valid detail");
        assert_eq!(parsed.id, "redhat.java");
        assert!(parsed.download_url.ends_with("universal.vsix"));
    }

    #[test]
    fn test_parse_sha256_file() {
        let valid = format!("{}  extension.vsix\n", "a".repeat(64));
        assert_eq!(parse_sha256_file(&valid), Some("a".repeat(64)));
        assert_eq!(parse_sha256_file(&"A".repeat(64)), Some("a".repeat(64)));
        assert_eq!(parse_sha256_file(&"a".repeat(63)), None);
        assert_eq!(parse_sha256_file(&"g".repeat(64)), None);
        assert_eq!(parse_sha256_file(""), None);
        assert_eq!(parse_sha256_file("  \n"), None);
    }

    #[test]
    fn test_validate_entry_name_rules() {
        assert_eq!(
            validate_entry_name("extension/out.js").expect("valid"),
            Some(PathBuf::from("out.js"))
        );
        assert_eq!(
            validate_entry_name("extension/").expect("root"),
            Some(PathBuf::new())
        );
        assert_eq!(
            validate_entry_name("other/file.txt").expect("outside prefix"),
            None
        );
        assert!(validate_entry_name("../evil").is_err());
        assert!(validate_entry_name("extension/../../evil").is_err());
        assert!(validate_entry_name("/absolute").is_err());
        assert!(validate_entry_name("extension\\evil").is_err());
        assert!(validate_entry_name("C:/evil").is_err());
        // Traversal outside the prefix is rejected too.
        assert!(validate_entry_name("other/../evil").is_err());
    }

    fn temp_dest() -> (PathBuf, PathBuf) {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::temp_dir().join(format!(
            "kizra-extensions-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let dest = base.join("managed");
        std::fs::create_dir_all(&dest).expect("create managed dir");
        (base, dest)
    }

    async fn build_zip(entries: &[(&str, &[u8], Option<u16>)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        let mut writer = ZipFileWriter::new(&mut buf);
        for (name, data, mode) in entries {
            let builder = ZipEntryBuilder::new((*name).into(), Compression::Stored);
            let builder = match mode {
                Some(mode) => builder.unix_permissions(*mode),
                None => builder,
            };
            writer.write_entry_whole(builder, data).await.unwrap();
        }
        writer.close().await.unwrap();
        buf.flush().await.unwrap();
        buf.into_inner()
    }

    fn manifest() -> Vec<u8> {
        br#"{"name":"Demo","publisher":"Pub","displayName":"Demo Ext","version":"1.2.3"}"#.to_vec()
    }

    #[test]
    fn test_install_valid_vsix_strips_prefix() {
        smol::block_on(async {
            let (base, dest) = temp_dest();
            let bytes = build_zip(&[
                ("extension/package.json", &manifest(), None),
                ("extension/out.js", b"hello", None),
                ("[Content_Types].xml", b"<xml/>", None),
            ])
            .await;
            let installed = install_vsix_bytes(
                bytes,
                &dest,
                Some(("pub.demo".to_string(), "1.2.3".to_string())),
                &InstallLimits::default(),
            )
            .await
            .expect("valid vsix installs");
            assert_eq!(installed.id, "pub.demo");
            assert_eq!(installed.version, "1.2.3");
            assert_eq!(installed.dir, dest.join("pub.demo-1.2.3"));
            assert_eq!(
                std::fs::read_to_string(installed.dir.join("out.js")).expect("out.js"),
                "hello"
            );
            assert!(installed.dir.join("package.json").exists());
            assert!(!installed.dir.join("[Content_Types].xml").exists());
            std::fs::remove_dir_all(&base).expect("cleanup");
        });
    }

    #[test]
    fn test_install_rejects_traversal_and_absolute_entries() {
        smol::block_on(async {
            let (base, dest) = temp_dest();
            for evil_name in ["../evil.txt", "extension/../../evil.txt", "/tmp/evil.txt"] {
                let bytes = build_zip(&[
                    ("extension/package.json", &manifest(), None),
                    (evil_name, b"evil", None),
                ])
                .await;
                let result =
                    install_vsix_bytes(bytes, &dest, None, &InstallLimits::default()).await;
                assert!(result.is_err(), "{evil_name} must be rejected");
                assert!(!base.join("evil.txt").exists());
            }
            assert!(!dest.join("pub.demo-1.2.3").exists());
            std::fs::remove_dir_all(&base).expect("cleanup");
        });
    }

    #[test]
    fn test_install_rejects_symlink_entries() {
        smol::block_on(async {
            let (base, dest) = temp_dest();
            // S_IFLNK | 0o777
            let bytes = build_zip(&[
                ("extension/package.json", &manifest(), None),
                ("extension/link", b"/etc/passwd", Some(0o120_777)),
            ])
            .await;
            let result = install_vsix_bytes(bytes, &dest, None, &InstallLimits::default()).await;
            assert!(result.is_err(), "symlink entry must be rejected");
            std::fs::remove_dir_all(&base).expect("cleanup");
        });
    }

    #[test]
    fn test_install_rejects_manifest_id_mismatch_and_oversize() {
        smol::block_on(async {
            let (base, dest) = temp_dest();
            let bytes = build_zip(&[("extension/package.json", &manifest(), None)]).await;
            let mismatch = install_vsix_bytes(
                bytes.clone(),
                &dest,
                Some(("other.extension".to_string(), "1.2.3".to_string())),
                &InstallLimits::default(),
            )
            .await;
            assert!(mismatch.is_err(), "id mismatch must be rejected");
            let version_mismatch = install_vsix_bytes(
                bytes,
                &dest,
                Some(("pub.demo".to_string(), "9.9.9".to_string())),
                &InstallLimits::default(),
            )
            .await;
            assert!(
                version_mismatch.is_err(),
                "version mismatch must be rejected"
            );

            let bytes = build_zip(&[
                ("extension/package.json", &manifest(), None),
                ("extension/big.js", b"12345", None),
            ])
            .await;
            let limits = InstallLimits {
                max_entries: 100,
                max_total_bytes: 8,
            };
            let oversize = install_vsix_bytes(bytes, &dest, None, &limits).await;
            assert!(oversize.is_err(), "oversize total must be rejected");
            assert!(!dest.join("pub.demo-1.2.3").exists());
            std::fs::remove_dir_all(&base).expect("cleanup");
        });
    }

    #[test]
    fn test_install_rejects_duplicate_entries() {
        smol::block_on(async {
            let (base, dest) = temp_dest();
            let bytes = build_zip(&[
                ("extension/package.json", &manifest(), None),
                ("./extension/out.js", b"one", None),
                ("extension/OUT.JS", b"two", None),
            ])
            .await;
            let result = install_vsix_bytes(bytes, &dest, None, &InstallLimits::default()).await;
            assert!(result.is_err(), "duplicate entries must be rejected");
            std::fs::remove_dir_all(&base).expect("cleanup");
        });
    }

    #[test]
    fn test_installed_extension_row_labels() {
        let managed = installed_extension_row(InstalledExtension {
            id: "pub.demo".to_string(),
            display_name: String::new(),
            version: Some("1.2.3".to_string()),
            dir: PathBuf::new(),
            managed: true,
            enabled: false,
        });
        // Empty display name falls back to the id; the toggle offers Enable.
        assert_eq!(managed.title, "pub.demo");
        assert_eq!(managed.subtitle, "pub.demo · 1.2.3");
        assert_eq!(managed.badge_label, "Kizra-managed");
        assert_eq!(managed.toggle_label, Some("Enable"));

        let external = installed_extension_row(InstalledExtension {
            id: "pub.other".to_string(),
            display_name: "Other Ext".to_string(),
            version: None,
            dir: PathBuf::from("/vscode-extensions/pub.other"),
            managed: false,
            enabled: true,
        });
        assert_eq!(external.title, "Other Ext");
        assert_eq!(external.subtitle, "pub.other");
        assert_eq!(external.badge_label, "External path");
        // External rows get a toggle too; only uninstall stays managed-only.
        assert_eq!(external.toggle_label, Some("Disable"));
        assert_eq!(external.dir, PathBuf::from("/vscode-extensions/pub.other"));

        let rows = installed_extension_rows(vec![InstalledExtension {
            id: "pub.demo".to_string(),
            display_name: "Demo Ext".to_string(),
            version: Some("  ".to_string()),
            dir: PathBuf::new(),
            managed: true,
            enabled: true,
        }]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].subtitle, "pub.demo");
        assert_eq!(rows[0].toggle_label, Some("Disable"));
    }

    #[test]
    fn test_resolve_redirect_pins_openvsx_host() {
        let current = "https://open-vsx.org/api/pub/demo/1.0.0/file/x.vsix";
        assert_eq!(
            resolve_redirect(current, "/api/pub/demo/1.0.0/file/y.vsix").expect("same host"),
            "https://open-vsx.org/api/pub/demo/1.0.0/file/y.vsix"
        );
        assert_eq!(
            resolve_redirect(current, "https://open-vsx.org/elsewhere").expect("same host"),
            "https://open-vsx.org/elsewhere"
        );
        assert!(resolve_redirect(current, "https://evil.example/x").is_err());
        assert!(resolve_redirect(current, "http://open-vsx.org/x").is_err());
        assert!(resolve_redirect(current, "//evil.example/x").is_err());
        assert!(resolve_redirect(current, "relative/path").is_err());
    }
}
