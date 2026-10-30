//! updates for windows.

use super::*;

/// Query a small JSON update feed. The feed URL is supplied at runtime so the
/// app stays independent of a particular hosting provider.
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
    let Ok(feed) = std::env::var("PICVIEWER_UPDATE_URL") else {
        open_alert(
            cx,
            "No update feed is configured. Set PICVIEWER_UPDATE_URL to a JSON feed with version and url fields."
                .to_string(),
        );
        return;
    };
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
        let parsed_latest_version = parsed
            .get("version")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let now = unix_now();
        cx.update(move |cx| {
            {
                let state = cx.global_mut::<AppState>();
                state.prefs.last_update_check = Some(now);
                state.latest_update_version = parsed_latest_version.clone();
                state.save();
            }
            if let Some(view) = cx.global::<AppState>().dialogs.about.view.clone() {
                view.update(cx, |dialog, cx| {
                    dialog.set_latest_version(parsed_latest_version.clone(), cx);
                });
            }
        });
        let latest = parsed
            .get("version")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        let download = parsed
            .get("url")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        cx.update(move |cx| {
            if latest.is_empty() {
                open_alert(cx, "Update feed did not contain a version.".to_string());
            } else if version_is_newer(&latest, crate::theme::APP_VERSION) {
                open_alert(
                    cx,
                    crate::i18n::tf(
                        "picViewerApp {} is available (current {}).\n{}",
                        &[&latest, crate::theme::APP_VERSION, &download],
                    ),
                );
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
}
