//! Update checks against the release feed.

use super::*;

/// Release feed used when `PICVIEWER_UPDATE_URL` is not set. Gitee's releases
/// API returns `{tag_name, html_url, assets: [...]}`; custom feeds may use the
/// simpler `{version, url}` shape, which is still supported.
const DEFAULT_UPDATE_FEED: &str =
    "https://gitee.com/api/v5/repos/1099764422/picViewerApp/releases/latest";

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
pub fn check_for_updates(cx: &mut App) {
    check_updates(cx, false);
}
/// `startup` mirrors qView's 4-hour throttled startup check.
pub fn check_updates(cx: &mut App, startup: bool) {
    const STARTUP_INTERVAL_SECS: i64 = 4 * 3600;
    if startup {
        let now = unix_now();
        if let Some(last) = cx.global::<AppState>().prefs.last_update_check
            && now.saturating_sub(last) < STARTUP_INTERVAL_SECS
        {
            return;
        }
    }
    let feed = std::env::var("PICVIEWER_UPDATE_URL")
        .ok()
        .filter(|feed| !feed.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_UPDATE_FEED.to_string());
    let request = cx.http_client().get(&feed, AsyncBody::empty(), true);
    cx.spawn(async move |cx| {
        use futures::AsyncReadExt;

        let response = match request.await {
            Ok(response) => response,
            Err(error) => {
                cx.update(|cx| {
                    open_alert(
                        cx,
                        crate::i18n::tf("Could not check for updates: {}", &[&error.to_string()]),
                    )
                });
                return;
            }
        };
        if !response.status().is_success() {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf(
                        "Update feed returned HTTP {}.",
                        &[&response.status().to_string()],
                    ),
                )
            });
            return;
        }
        let mut response = response;
        let mut body = Vec::new();
        if let Err(error) = response
            .body_mut()
            .take(1024 * 1024)
            .read_to_end(&mut body)
            .await
        {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::tf("Could not read update feed: {}", &[&error.to_string()]),
                )
            });
            return;
        }
        let parsed: serde_json::Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(error) => {
                cx.update(|cx| {
                    open_alert(
                        cx,
                        crate::i18n::tf("Invalid update feed: {}", &[&error.to_string()]),
                    )
                });
                return;
            }
        };
        let Some((latest, download)) = parse_release(&parsed) else {
            cx.update(|cx| {
                open_alert(
                    cx,
                    crate::i18n::t("Update feed did not contain a version.").to_string(),
                )
            });
            return;
        };
        let now = unix_now();
        let latest_for_about = latest.clone();
        cx.update(move |cx| {
            {
                let state = cx.global_mut::<AppState>();
                state.prefs.last_update_check = Some(now);
                state.latest_update_version = Some(latest_for_about.clone());
                state.save();
            }
            if let Some(view) = cx.global::<AppState>().dialogs.about.view.clone() {
                view.update(cx, |dialog, cx| {
                    dialog.set_latest_version(Some(latest_for_about.clone()), cx);
                });
            }
        });
        cx.update(move |cx| {
            if version_is_newer(&latest, crate::theme::APP_VERSION) {
                let message = match download.as_deref() {
                    Some(url) => crate::i18n::tf(
                        "picViewerApp {} is available (current {}).\n{}",
                        &[&latest, crate::theme::APP_VERSION, url],
                    ),
                    None => crate::i18n::tf(
                        "picViewerApp {} is available (current {}).",
                        &[&latest, crate::theme::APP_VERSION],
                    ),
                };
                open_alert_with_link(cx, message, download);
            } else {
                open_alert(
                    cx,
                    crate::i18n::tf(
                        "picViewerApp {} is up to date.",
                        &[crate::theme::APP_VERSION],
                    ),
                );
            }
        });
    })
    .detach();
}

/// Accept both the simple `{version, url}` feed and the Gitee Releases API.
fn parse_release(value: &serde_json::Value) -> Option<(String, Option<String>)> {
    let version = value
        .get("version")
        .or_else(|| value.get("tag_name"))
        .and_then(|value| value.as_str())?
        .trim_start_matches(['v', 'V'])
        .to_string();
    if version.is_empty() {
        return None;
    }
    let url = value
        .get("url")
        .or_else(|| value.get("html_url"))
        .or_else(|| {
            value
                .get("assets")
                .and_then(|assets| assets.as_array())
                .and_then(|assets| assets.first())
                .and_then(|asset| asset.get("browser_download_url"))
        })
        .and_then(|value| value.as_str())
        .map(str::to_string);
    Some((version, url))
}
fn version_is_newer(candidate: &str, current: &str) -> bool {
    fn parse(value: &str) -> Vec<u64> {
        value
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| {
                part.chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0)
            })
            .collect()
    }
    let mut candidate = parse(candidate);
    let mut current = parse(current);
    let length = candidate.len().max(current.len());
    candidate.resize(length, 0);
    current.resize(length, 0);
    candidate > current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_versions_compare_numerically() {
        assert!(version_is_newer("0.2.0", "0.1.0"));
        assert!(version_is_newer("v0.1.10", "0.1.9"));
        assert!(!version_is_newer("0.1.0", "0.1.0"));
        assert!(!version_is_newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn update_release_parses_simple_and_gitee_feeds() {
        let simple = serde_json::json!({
            "version": "v0.3.0",
            "url": "https://example.com/picViewerApp.zip",
        });
        assert_eq!(
            parse_release(&simple),
            Some((
                "0.3.0".to_string(),
                Some("https://example.com/picViewerApp.zip".to_string())
            ))
        );

        let gitee = serde_json::json!({
            "tag_name": "v7.1",
            "html_url": "https://gitee.com/1099764422/picViewerApp/releases/v7.1",
            "assets": [{ "browser_download_url": "https://example.com/a.zip" }],
        });
        assert_eq!(
            parse_release(&gitee),
            Some((
                "7.1".to_string(),
                Some("https://gitee.com/1099764422/picViewerApp/releases/v7.1".to_string())
            ))
        );

        let asset_only = serde_json::json!({
            "tag_name": "7.2",
            "assets": [{ "browser_download_url": "https://example.com/b.zip" }],
        });
        assert_eq!(
            parse_release(&asset_only),
            Some((
                "7.2".to_string(),
                Some("https://example.com/b.zip".to_string())
            ))
        );

        assert_eq!(parse_release(&serde_json::json!({})), None);
        assert_eq!(parse_release(&serde_json::json!({ "version": "" })), None);
    }
}
