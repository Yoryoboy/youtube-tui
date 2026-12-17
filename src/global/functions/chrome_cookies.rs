//! Load YouTube login cookies directly from a local Chrome profile.
//!
//! Cookie values are secrets: they are only ever kept in memory and handed to the
//! account client. Never log, print or persist them.

use std::{error::Error, path::PathBuf};

/// A cookie as read from the browser database (only the fields needed here)
pub struct BrowserCookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
}

/// Default Chrome user data directory on this platform
pub fn default_chrome_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("google-chrome"))
}

/// Find the profile directory (e.g. `Profile 2`) matching `query` in the contents of Chrome's
/// `Local State` file.
///
/// `query` matches, case-insensitively, the profile directory name, the profile display name,
/// the signed-in account email or the part of that email before the `@`.
pub fn resolve_profile_dir(local_state: &str, query: &str) -> Option<String> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return None;
    }

    let local_state: serde_json::Value = serde_json::from_str(local_state).ok()?;
    let profiles = local_state.get("profile")?.get("info_cache")?.as_object()?;
    let field = |info: &serde_json::Value, key: &str| {
        info.get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_lowercase()
    };

    // lower rank is a more specific match: directory, display name, full email, email username
    let rank = |dir: &str, info: &serde_json::Value| {
        let email = field(info, "user_name");
        if dir.to_lowercase() == query {
            Some(0)
        } else if field(info, "name") == query {
            Some(1)
        } else if email == query {
            Some(2)
        } else if email.split_once('@').is_some_and(|(user, _)| user == query) {
            Some(3)
        } else {
            None
        }
    };

    profiles
        .iter()
        .filter_map(|(dir, info)| rank(dir, info).map(|rank| (rank, dir)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, dir)| dir.clone())
}

/// Build a `Cookie` header value from the cookies YouTube uses for login
/// (domain `.youtube.com`, path `/`), keeping the browser's order.
pub fn youtube_cookie_header(cookies: &[BrowserCookie]) -> String {
    cookies
        .iter()
        .filter(|cookie| cookie.domain == ".youtube.com" && cookie.path == "/")
        .map(|cookie| format!("{}={}", cookie.name, cookie.value))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Read the YouTube login cookie header from the Chrome profile matching `profile`.
///
/// `chrome_dir` overrides the Chrome user data directory (defaults to `~/.config/google-chrome`).
/// Errors never contain cookie values.
#[cfg(feature = "account")]
pub fn load_chrome_youtube_cookie(
    chrome_dir: Option<&str>,
    profile: &str,
) -> Result<String, Box<dyn Error>> {
    let chrome_dir = match chrome_dir.filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => default_chrome_dir().ok_or("could not find the Chrome config directory")?,
    };

    let local_state_path = chrome_dir.join("Local State");
    let local_state = std::fs::read_to_string(&local_state_path).map_err(|e| {
        format!(
            "could not read Chrome profiles in `{}`: {e}",
            chrome_dir.display()
        )
    })?;
    if serde_json::from_str::<serde_json::Value>(&local_state).is_err() {
        return Err(format!("could not parse `{}`", local_state_path.display()).into());
    }
    let profile_dir = resolve_profile_dir(&local_state, profile)
        .ok_or_else(|| format!("no Chrome profile matches `{profile}`"))?;

    let profile_path = chrome_dir.join(&profile_dir);
    let db = [
        profile_path.join("Network").join("Cookies"),
        profile_path.join("Cookies"),
    ]
    .into_iter()
    .find(|path| path.exists())
    .ok_or_else(|| format!("Chrome profile `{profile_dir}` has no cookie database"))?;

    let cookies = rookie::any_browser(
        &db.to_string_lossy(),
        Some(vec![String::from("youtube.com")]),
        None,
    )
    .map_err(|e| {
        // keep only the first meaningful line, rookie appends multi-line advice
        let reason = e.to_string();
        let reason = reason
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_string();
        format!(
            "could not read the Chrome cookies of `{profile_dir}` (is the system keyring unlocked?): {reason}"
        )
    })?
    .into_iter()
    .map(|cookie| BrowserCookie {
        domain: cookie.domain,
        path: cookie.path,
        name: cookie.name,
        value: cookie.value,
    })
    .collect::<Vec<_>>();

    let header = youtube_cookie_header(&cookies);
    if header.is_empty() {
        return Err(format!(
            "Chrome profile `{profile_dir}` has no YouTube login cookies, sign in to YouTube there first"
        )
        .into());
    }
    Ok(header)
}

#[cfg(not(feature = "account"))]
pub fn load_chrome_youtube_cookie(
    _chrome_dir: Option<&str>,
    _profile: &str,
) -> Result<String, Box<dyn Error>> {
    Err("youtube-tui was built without the `account` feature".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL_STATE: &str = r#"{
        "profile": {
            "info_cache": {
                "Default": {"name": "Personal", "user_name": "someone@example.com"},
                "Profile 2": {"name": "Work", "user_name": "93jads@gmail.com"},
                "Profile 4": {"name": "93JADS-alt", "user_name": ""}
            }
        }
    }"#;

    #[test]
    fn resolves_by_email_local_part() {
        assert_eq!(
            resolve_profile_dir(LOCAL_STATE, "93jads").as_deref(),
            Some("Profile 2")
        );
    }

    #[test]
    fn resolves_by_full_email_dir_and_display_name() {
        assert_eq!(
            resolve_profile_dir(LOCAL_STATE, "93jads@gmail.com").as_deref(),
            Some("Profile 2")
        );
        assert_eq!(
            resolve_profile_dir(LOCAL_STATE, "profile 2").as_deref(),
            Some("Profile 2")
        );
        assert_eq!(
            resolve_profile_dir(LOCAL_STATE, "personal").as_deref(),
            Some("Default")
        );
    }

    #[test]
    fn exact_display_name_wins_over_email_part() {
        assert_eq!(
            resolve_profile_dir(LOCAL_STATE, "93jads-alt").as_deref(),
            Some("Profile 4")
        );
    }

    #[test]
    fn unknown_profile_or_bad_json_is_none() {
        assert_eq!(resolve_profile_dir(LOCAL_STATE, "nobody"), None);
        assert_eq!(resolve_profile_dir("not json", "93jads"), None);
        assert_eq!(resolve_profile_dir(LOCAL_STATE, ""), None);
    }

    fn c(domain: &str, path: &str, name: &str, value: &str) -> BrowserCookie {
        BrowserCookie {
            domain: domain.into(),
            path: path.into(),
            name: name.into(),
            value: value.into(),
        }
    }

    #[test]
    fn header_keeps_only_root_youtube_cookies() {
        let cookies = vec![
            c(".youtube.com", "/", "SID", "a"),
            c("www.youtube.com", "/", "OTHER", "x"),
            c(".youtube.com", "/watch", "PATHED", "y"),
            c(".google.com", "/", "SID", "z"),
            c(".youtube.com", "/", "SAPISID", "b"),
        ];
        assert_eq!(youtube_cookie_header(&cookies), "SID=a; SAPISID=b");
    }

    #[test]
    fn header_is_empty_without_youtube_cookies() {
        assert_eq!(youtube_cookie_header(&[]), "");
        assert_eq!(
            youtube_cookie_header(&[c(".google.com", "/", "SID", "z")]),
            ""
        );
    }
}
