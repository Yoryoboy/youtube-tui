//! Account login failure paths, through the public API. Never touches a real Chrome profile.
use youtube_tui::config::AccountConfig;
use youtube_tui::global::functions::{chrome_cookies::load_chrome_youtube_cookie, text_command};
use youtube_tui::global::structs::{load_account_list, AccountList};

fn tmpdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("yt-tui-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn missing_chrome_dir_is_an_error() {
    let dir = tmpdir("missing").join("nope");
    let err = load_chrome_youtube_cookie(Some(dir.to_str().unwrap()), "x")
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("could not read Chrome profiles in `"),
        "{err}"
    );
}

#[test]
fn unknown_profile_and_missing_cookie_db() {
    let dir = tmpdir("state");
    std::fs::write(
        dir.join("Local State"),
        r#"{"profile":{"info_cache":{"Profile 9":{"name":"P9","user_name":"a@b.c"}}}}"#,
    )
    .unwrap();
    let dir = dir.to_str().unwrap();
    assert_eq!(
        load_chrome_youtube_cookie(Some(dir), "nobody")
            .unwrap_err()
            .to_string(),
        "no Chrome profile matches `nobody`"
    );
    assert_eq!(
        load_chrome_youtube_cookie(Some(dir), "a")
            .unwrap_err()
            .to_string(),
        "Chrome profile `Profile 9` has no cookie database"
    );
}

#[test]
fn malformed_local_state_is_reported_as_such() {
    let dir = tmpdir("malformed");
    std::fs::write(dir.join("Local State"), "not json").unwrap();
    assert_eq!(
        load_chrome_youtube_cookie(Some(dir.to_str().unwrap()), "a")
            .unwrap_err()
            .to_string(),
        format!("could not parse `{}`", dir.join("Local State").display())
    );
}

#[test]
fn undecryptable_cookie_db_gives_a_one_line_hint() {
    let dir = tmpdir("baddb");
    std::fs::write(
        dir.join("Local State"),
        r#"{"profile":{"info_cache":{"Default":{"name":"P","user_name":""}}}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("Default").join("Network")).unwrap();
    std::fs::write(
        dir.join("Default").join("Network").join("Cookies"),
        "garbage",
    )
    .unwrap();
    let err = load_chrome_youtube_cookie(Some(dir.to_str().unwrap()), "default")
        .unwrap_err()
        .to_string();
    assert!(!err.contains('\n'), "{err:?}");
    assert!(
        err.starts_with(
            "could not read the Chrome cookies of `Default` (is the system keyring unlocked?)"
        ),
        "{err}"
    );
}

#[test]
fn account_pages_error_without_panic() {
    for profile in ["", "   "] {
        let config = AccountConfig {
            chrome_profile: profile.into(),
            chrome_dir: String::new(),
        };
        assert_eq!(
            load_account_list(AccountList::Feed, &config, 0)
                .err()
                .unwrap()
                .to_string(),
            "No YouTube account set up: set `account.chrome_profile` in main.yml"
        );
    }
    let config = AccountConfig {
        chrome_profile: "x".into(),
        chrome_dir: tmpdir("acct").join("nope").to_string_lossy().into(),
    };
    for list in [
        AccountList::Feed,
        AccountList::History,
        AccountList::Subscriptions,
        AccountList::WatchLater,
    ] {
        assert!(load_account_list(list, &config, 0).is_err());
    }
}

#[test]
fn loadpage_cli_validation() {
    for page in ["ytfeed", "ythistory", "ytsubs", "watchlater"] {
        assert_eq!(
            text_command(&format!("loadpage {page} extra")),
            Some(format!("Usage: `loadpage {page}`"))
        );
        assert_eq!(text_command(&format!("loadpage {page}")), None);
    }
    // existing pages keep their behaviour
    assert_eq!(
        text_command("loadpage library extra"),
        Some(String::from("Usage: `loadpage library`"))
    );
}
