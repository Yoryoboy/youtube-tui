//! `syncplay` through the public API and the real binary, with a fake `mpv`.
//! No network, no real mpv and no Chrome profile are ever touched.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use youtube_tui::global::functions::{syncplay, text_command};

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yt-tui-syncplay-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A fake `mpv` that records its arguments (one per line) and exits with `code`
fn fake_mpv(dir: &Path, code: i32) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = bin.join("mpv");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{}'\nexit {code}\n",
            dir.join("mpv-args").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn syncplay_bin(dir: &Path, path_dir: &Path, args: &[&str]) -> Output {
    let home = dir.join("home");
    fs::create_dir_all(&home).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_youtube-tui"));
    command.arg("syncplay").args(args);
    // an empty home: no config, so no account
    for (key, value) in [
        ("HOME", home.clone()),
        ("XDG_CONFIG_HOME", home.join("config")),
        ("XDG_DATA_HOME", home.join("data")),
        ("XDG_RUNTIME_DIR", dir.to_path_buf()),
        ("PATH", path_dir.to_path_buf()),
    ] {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[test]
fn cli_splits_id_start_and_passthrough() {
    let args: Vec<String> = ["dQw4w9WgXcQ", "973", "--", "--no-video", "--title=a b"]
        .map(String::from)
        .to_vec();
    let parsed = syncplay::parse_args(&args).unwrap();
    assert_eq!(parsed.video_id, "dQw4w9WgXcQ");
    assert_eq!(parsed.start, 973.0);
    assert_eq!(parsed.mpv_args, ["--no-video", "--title=a b"]);
}

#[test]
fn bad_arguments_print_usage_and_exit_2_without_starting_anything() {
    let dir = tmpdir("badargs");
    let out = syncplay_bin(&dir, &fake_mpv(&dir, 0), &["nope"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Invalid video ID `nope`"), "{stderr}");
    assert!(stderr.contains(syncplay::USAGE), "{stderr}");
    assert!(!dir.join("mpv-args").exists(), "mpv must not start");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn without_an_account_it_still_plays_resumes_and_warns_once() {
    let dir = tmpdir("noaccount");
    let out = syncplay_bin(
        &dir,
        &fake_mpv(&dir, 3),
        &["dQw4w9WgXcQ", "973", "--", "--no-video", "--title=a b", ""],
    );
    // exits with mpv's exit code
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("progress will not be synced"), "{stderr}");

    let recorded = fs::read_to_string(dir.join("mpv-args")).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(lines[0], "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert_eq!(lines[1], "--start=973");
    assert!(
        lines[2].starts_with("--input-ipc-server=") && lines[2].contains(dir.to_str().unwrap()),
        "{}",
        lines[2]
    );
    assert_eq!(&lines[3..], ["--no-video", "--title=a b", ""]);

    // no IPC socket is left behind
    let leftovers = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".sock"))
        .count();
    assert_eq!(leftovers, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_mpv_exits_127() {
    let dir = tmpdir("nompv");
    let empty = dir.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let out = syncplay_bin(&dir, &empty, &["dQw4w9WgXcQ"]);
    assert_eq!(out.status.code(), Some(127));
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not start mpv"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn help_lists_syncplay_and_existing_commands_are_unchanged() {
    let help = text_command("help").unwrap();
    assert!(help.contains("syncplay [id] [start] [-- args]"), "{help}");
    assert!(help.contains("loadpage popular"));
    assert!(text_command("version").unwrap().starts_with("youtube-tui "));
    // loadpage validation untouched
    assert_eq!(text_command("loadpage popular"), None);
    assert_eq!(
        text_command("loadpage popular extra"),
        Some("Usage: `loadpage popular`".to_string())
    );
    // never falls through to the TUI
    assert_eq!(
        text_command("syncplay x"),
        Some(syncplay::USAGE.to_string())
    );
}
