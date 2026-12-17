//! `syncplay` through the public API and the real binary, with a fake `mpv`.
//! No network, no real mpv and no Chrome profile are ever touched.
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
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
    syncplay_command(dir, path_dir, args).output().unwrap()
}

fn syncplay_command(dir: &Path, path_dir: &Path, args: &[&str]) -> Command {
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
    command
}

fn sockets_in(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".sock"))
        .count()
}

/// A fake `mpv` that creates its IPC socket file, reports its pid and then waits for a signal
fn waiting_mpv(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = bin.join("mpv");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nPATH=/usr/bin:/bin\necho $$ > '{pid}'\n\
             for a in \"$@\"; do case \"$a\" in --input-ipc-server=*) : > \"${{a#--input-ipc-server=}}\";; esac; done\n\
             : > '{started}'\nexec sleep 60\n",
            pid = dir.join("mpv-pid").display(),
            started = dir.join("mpv-started").display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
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

#[test]
fn video_urls_are_synced_like_ids() {
    let dir = tmpdir("url");
    let out = syncplay_bin(
        &dir,
        &fake_mpv(&dir, 0),
        &["https://youtu.be/dQw4w9WgXcQ?t=5", "12", "--", "--no-video"],
    );
    assert_eq!(out.status.code(), Some(0));
    let recorded = fs::read_to_string(dir.join("mpv-args")).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(lines[0], "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    assert_eq!(lines[1], "--start=12");
    assert!(lines[2].starts_with("--input-ipc-server="), "{}", lines[2]);
    assert_eq!(lines[3], "--no-video");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn other_targets_run_plain_mpv_without_syncing_or_warnings() {
    for target in [
        "https://www.youtube.com/playlist?list=PLabcdefghijk",
        "https://www.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw/videos",
        "https://invidious.example.com/watch?v=dQw4w9WgXcQ",
    ] {
        let dir = tmpdir("passthrough");
        let out = syncplay_bin(
            &dir,
            &fake_mpv(&dir, 4),
            &[target, "30", "--", "--no-video", "--title=a b"],
        );
        // mpv's own exit code, and nothing on either stream
        assert_eq!(out.status.code(), Some(4), "{target}");
        assert!(out.stdout.is_empty());
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let recorded = fs::read_to_string(dir.join("mpv-args")).unwrap();
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            [target, "--start=30", "--no-video", "--title=a b"]
        );
        assert_eq!(sockets_in(&dir), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn passthrough_without_start_adds_no_start_option() {
    let dir = tmpdir("passthrough-nostart");
    let out = syncplay_bin(
        &dir,
        &fake_mpv(&dir, 0),
        &["https://www.youtube.com/playlist?list=PLabcdefghijk"],
    );
    assert_eq!(out.status.code(), Some(0));
    let recorded = fs::read_to_string(dir.join("mpv-args")).unwrap();
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        ["https://www.youtube.com/playlist?list=PLabcdefghijk"]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn passthrough_with_missing_mpv_exits_127() {
    let dir = tmpdir("passthrough-nompv");
    let empty = dir.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let out = syncplay_bin(&dir, &empty, &["https://example.com/list"]);
    assert_eq!(out.status.code(), Some(127));
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not start mpv"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn termination_signals_stop_mpv_and_leave_no_socket_behind() {
    for (signal, name) in [("INT", "SIGINT"), ("TERM", "SIGTERM"), ("HUP", "SIGHUP")] {
        let dir = tmpdir(&format!("signal-{signal}"));
        let mut child = syncplay_command(&dir, &waiting_mpv(&dir), &["dQw4w9WgXcQ"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        wait_for("the fake mpv to start", || dir.join("mpv-started").exists());
        assert_eq!(sockets_in(&dir), 1, "the fake mpv creates the socket");
        let mpv_pid = fs::read_to_string(dir.join("mpv-pid")).unwrap();
        let mpv_pid = mpv_pid.trim().to_string();

        let sent = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(child.id().to_string())
            .status()
            .unwrap();
        assert!(sent.success());

        let mut status = None;
        wait_for("syncplay to exit", || {
            status = child.try_wait().unwrap();
            status.is_some()
        });
        let signal_number = match signal {
            "INT" => 2,
            "TERM" => 15,
            _ => 1,
        };
        assert_eq!(status.unwrap().code(), Some(128 + signal_number), "{name}");
        assert_eq!(sockets_in(&dir), 0, "{name} left the socket behind");
        assert!(
            !Path::new("/proc").join(&mpv_pid).exists(),
            "{name} left mpv running"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
