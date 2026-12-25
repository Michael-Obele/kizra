use anyhow::{Context as _, Result, anyhow};
use futures::AsyncReadExt;
use http_client::{AsyncBody, HttpClient, HttpRequestExt, Request, Url};
use serde::{Deserialize, Deserializer};
use std::{sync::Arc, time::Duration};

const GITHUB_API_URL: &str = "https://api.github.com";
const GITHUB_RELEASE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

pub struct GitHubLspBinaryVersion {
    pub name: String,
    pub url: String,
    pub digest: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct GithubRelease {
    pub tag_name: String,
    pub published_at: Option<String>,
    #[serde(rename = "prerelease")]
    pub pre_release: bool,
    pub assets: Vec<GithubReleaseAsset>,
    pub tarball_url: String,
    pub zipball_url: String,
}

#[derive(Deserialize, Debug)]
pub struct GithubReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default, deserialize_with = "deserialize_sha256_digest")]
    pub digest: Option<String>,
}

fn deserialize_sha256_digest<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    const PREFIX: &str = "sha256:";

    let mut digest = Option::<String>::deserialize(deserializer)?;
    if let Some(digest) = digest.as_mut()
        && digest.starts_with(PREFIX)
    {
        digest.replace_range(..PREFIX.len(), "");
    }
    Ok(digest)
}

fn select_latest_release(
    releases: Vec<GithubRelease>,
    require_assets: bool,
    pre_release: bool,
) -> Option<GithubRelease> {
    releases
        .into_iter()
        .filter(|release| !require_assets || !release.assets.is_empty())
        .filter(|release| release.pre_release == pre_release)
        // The list endpoint does not reliably return releases newest-first:
        // this fork's list led with an older prerelease for hours after a
        // newer one published, so trusting list position picks stale
        // builds. Compare published timestamps instead; ISO 8601 strings
        // sort lexicographically, and drafts (None) sort oldest.
        .max_by(|a, b| a.published_at.cmp(&b.published_at))
}

pub async fn latest_github_release(
    repo_name_with_owner: &str,
    require_assets: bool,
    pre_release: bool,
    http: Arc<dyn HttpClient>,
) -> anyhow::Result<GithubRelease> {
    let url = format!("{GITHUB_API_URL}/repos/{repo_name_with_owner}/releases");

    let request = github_api_request(&url)?;

    let mut response = http
        .send(request)
        .await
        .context("error fetching latest release")?;

    let mut body = Vec::new();
    response
        .body_mut()
        .read_to_end(&mut body)
        .await
        .context("error reading latest release")?;

    if response.status().is_client_error() {
        return Err(github_response_error(response.status(), body.as_slice()));
    }

    let releases = match serde_json::from_slice::<Vec<GithubRelease>>(body.as_slice()) {
        Ok(releases) => releases,

        Err(err) => {
            log::error!("Error deserializing: {err:?}");
            log::error!(
                "GitHub API response text: {:?}",
                String::from_utf8_lossy(body.as_slice())
            );
            anyhow::bail!("error deserializing latest release: {err:?}");
        }
    };

    select_latest_release(releases, require_assets, pre_release).context("finding a prerelease")
}

pub async fn get_release_by_tag_name(
    repo_name_with_owner: &str,
    tag: &str,
    http: Arc<dyn HttpClient>,
) -> anyhow::Result<GithubRelease> {
    let url = format!("{GITHUB_API_URL}/repos/{repo_name_with_owner}/releases/tags/{tag}");

    let request = github_api_request(&url)?;

    let mut response = http
        .send(request)
        .await
        .context("error fetching latest release")?;

    let mut body = Vec::new();
    let status = response.status();
    response
        .body_mut()
        .read_to_end(&mut body)
        .await
        .context("error reading latest release")?;

    if status.is_client_error() {
        return Err(github_response_error(status, body.as_slice()));
    }

    let release = serde_json::from_slice::<GithubRelease>(body.as_slice()).map_err(|err| {
        log::error!("Error deserializing: {err:?}");
        log::error!(
            "GitHub API response text: {:?}",
            String::from_utf8_lossy(body.as_slice())
        );
        anyhow!("error deserializing GitHub release: {err:?}")
    })?;

    Ok(release)
}

fn github_response_error(status: http_client::http::StatusCode, body: &[u8]) -> anyhow::Error {
    let text = String::from_utf8_lossy(body);
    // GitHub reports both exhausted primary limits and secondary limits this
    // way, and the bare JSON body does not tell the user what to do about it.
    let rate_limit_hint = if status == http_client::http::StatusCode::TOO_MANY_REQUESTS
        || text.to_ascii_lowercase().contains("rate limit")
    {
        "\n\nGitHub's API rate limit was reached. Set GITHUB_TOKEN (or GH_TOKEN) to authenticate these requests, or wait for the limit to reset."
    } else {
        ""
    };
    anyhow!(
        "status error {}, response: {text:?}{rate_limit_hint}",
        status.as_u16()
    )
}

fn github_api_request(url: &str) -> Result<Request<AsyncBody>> {
    Request::get(url)
        .follow_redirects(http_client::RedirectPolicy::FollowAll)
        .timeout(GITHUB_RELEASE_REQUEST_TIMEOUT)
        .when_some(
            std::env::var("GITHUB_TOKEN")
                .or_else(|_| std::env::var("GH_TOKEN"))
                .ok(),
            |builder, token| builder.header("Authorization", format!("Bearer {}", token)),
        )
        .body(Default::default())
        .map_err(Into::into)
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum AssetKind {
    TarGz,
    TarBz2,
    Gz,
    Zip,
}

pub fn build_asset_url(repo_name_with_owner: &str, tag: &str, kind: AssetKind) -> Result<String> {
    let mut url = Url::parse(&format!(
        "https://github.com/{repo_name_with_owner}/archive/refs/tags",
    ))?;
    // We're pushing this here, because tags may contain `/` and other characters
    // that need to be escaped.
    let asset_filename = format!(
        "{tag}.{extension}",
        extension = match kind {
            AssetKind::TarGz => "tar.gz",
            AssetKind::TarBz2 => "tar.bz2",
            AssetKind::Gz => "gz",
            AssetKind::Zip => "zip",
        }
    );
    url.path_segments_mut()
        .map_err(|()| anyhow!("cannot modify url path segments"))?
        .push(&asset_filename);
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        AssetKind, GITHUB_RELEASE_REQUEST_TIMEOUT, GithubRelease, GithubReleaseAsset,
        build_asset_url, github_api_request, select_latest_release,
    };
    use http_client::RequestTimeout;

    #[test]
    fn test_asset_digest_deserialization() {
        let parse = |json: &str| {
            serde_json::from_str::<GithubReleaseAsset>(json)
                .unwrap()
                .digest
        };

        assert_eq!(
            parse(r#"{"name":"a","browser_download_url":"u","digest":"sha256:abc"}"#),
            Some("abc".to_string())
        );
        assert_eq!(
            parse(r#"{"name":"a","browser_download_url":"u","digest":"abc"}"#),
            Some("abc".to_string())
        );
        assert_eq!(
            parse(r#"{"name":"a","browser_download_url":"u","digest":null}"#),
            None
        );
        assert_eq!(parse(r#"{"name":"a","browser_download_url":"u"}"#), None);
    }

    #[test]
    fn github_api_requests_have_a_total_deadline() {
        let request =
            github_api_request("https://api.github.com/repos/zed-industries/zed/releases").unwrap();

        assert_eq!(
            request.extensions().get::<RequestTimeout>(),
            Some(&RequestTimeout(GITHUB_RELEASE_REQUEST_TIMEOUT))
        );
    }

    #[test]
    fn select_latest_release_picks_newest_published_at_regardless_of_list_order() {
        fn release(
            tag: &str,
            published_at: &str,
            pre_release: bool,
            asset_count: usize,
        ) -> GithubRelease {
            GithubRelease {
                tag_name: tag.to_string(),
                published_at: Some(published_at.to_string()),
                pre_release,
                assets: (0..asset_count)
                    .map(|i| GithubReleaseAsset {
                        name: format!("asset-{i}"),
                        browser_download_url: "https://example.test/asset".to_string(),
                        digest: None,
                    })
                    .collect(),
                tarball_url: String::new(),
                zipball_url: String::new(),
            }
        }

        let releases = vec![
            release("v1.33.0+nightly.f1d847", "2026-12-25T13:26:19Z", true, 1),
            release("v1.33.0+nightly.a4bc1c", "2026-12-25T17:22:50Z", true, 1),
            release(
                "v2.0.0+nightly.newer-no-assets",
                "2026-12-25T18:00:00Z",
                true,
                0,
            ),
            release("v9.9.9", "2026-12-25T19:00:00Z", false, 1),
        ];

        let selected = select_latest_release(releases, true, true).expect("a release");
        assert_eq!(selected.tag_name, "v1.33.0+nightly.a4bc1c");
    }

    #[test]
    fn test_build_asset_url() {
        let tag = "release/2.3.5";
        let repo_name_with_owner = "microsoft/vscode-eslint";

        let tarball = build_asset_url(repo_name_with_owner, tag, AssetKind::TarGz).unwrap();
        assert_eq!(
            tarball,
            "https://github.com/microsoft/vscode-eslint/archive/refs/tags/release%2F2.3.5.tar.gz"
        );

        let zip = build_asset_url(repo_name_with_owner, tag, AssetKind::Zip).unwrap();
        assert_eq!(
            zip,
            "https://github.com/microsoft/vscode-eslint/archive/refs/tags/release%2F2.3.5.zip"
        );
    }
}
