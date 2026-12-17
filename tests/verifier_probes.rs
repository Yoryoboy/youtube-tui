//! Verifier probes: ping host allowlist, seek segments, resume boundaries, env exposure.
use youtube_tui::global::{
    common::CommonVideo,
    functions::syncplay::{self, build_ping_url, Ping, PingContext, PingKind, Tracker},
    structs::{resume_secs, Item},
};

fn ctx() -> PingContext {
    PingContext {
        cpn: "ABCDEFGHIJKLMNOP".into(),
        client_name: "WEB".into(),
        client_version: "2.x".into(),
        length_secs: 600,
    }
}
fn ping(final_ping: bool) -> Ping {
    Ping {
        kind: PingKind::Watchtime,
        cmt: 5.0,
        st: 1.0,
        et: 5.0,
        rt: 1.0,
        paused: false,
        final_ping,
    }
}

#[test]
fn ping_hosts_outside_youtube_are_refused() {
    for base in [
        "http://www.youtube.com/api/stats/watchtime?docid=a",
        "http://s.youtube.com/api/stats/watchtime?docid=a",
        "https://evil.example/api/stats/watchtime",
        "https://www.youtube.com.evil.example/api",
        "https://evilyoutube.com/api",
        "https://youtube.com/api/stats/watchtime",
        "https://m.youtube.com/api/stats/watchtime",
        "https://www.youtube.com:8443/api/stats/watchtime",
        "https://user:pw@www.youtube.com/api/stats/watchtime",
        "https://user@s.youtube.com/api/stats/watchtime",
        "https://www.youtube.com./api/stats/watchtime",
        "file:///etc/passwd",
        "",
    ] {
        assert!(
            build_ping_url(base, &ctx(), &ping(false)).is_err(),
            "accepted {base:?}"
        );
    }
}

#[test]
fn youtube_ping_hosts_are_accepted_and_s_is_rewritten() {
    for base in [
        "https://s.youtube.com/api/stats/watchtime?docid=a&st=9&et=1&final=1",
        "https://www.youtube.com/api/stats/watchtime?docid=a",
        "https://WWW.YouTube.com/api/stats/watchtime?docid=a",
        "https://www.youtube.com:443/api/stats/watchtime?docid=a",
    ] {
        let url =
            build_ping_url(base, &ctx(), &ping(false)).unwrap_or_else(|e| panic!("{base}: {e}"));
        assert!(
            url.starts_with("https://www.youtube.com/api/stats/watchtime?"),
            "{url}"
        );
        assert!(!url.contains("final="), "{url}");
        assert_eq!(
            url.matches("&st=").count() + url.matches("?st=").count(),
            1,
            "{url}"
        );
    }
}

fn check_segments(pings: &[Ping]) {
    for p in pings {
        assert!(p.st <= p.et, "st > et: {p:?}");
    }
}

#[test]
fn forward_and_backward_seeks_close_the_segment_without_inversion() {
    let mut t = Tracker::new();
    let mut all = t.tick(0.0, Some(100.0), Some(false));
    assert_eq!(all[0].kind, PingKind::Playback);
    all.extend(t.tick(1.0, Some(101.0), Some(false)));
    let fwd = t.tick(2.0, Some(500.0), Some(false));
    assert_eq!(fwd.len(), 1, "forward seek must close a segment");
    assert_eq!((fwd[0].st, fwd[0].et), (100.0, 101.0));
    all.extend(fwd);
    all.extend(t.tick(3.0, Some(501.0), Some(false)));
    let back = t.tick(4.0, Some(50.0), Some(false));
    assert_eq!(back.len(), 1, "backward seek must close a segment");
    assert_eq!((back[0].st, back[0].et), (500.0, 501.0));
    all.extend(back);
    all.extend(t.tick(5.0, Some(51.0), Some(false)));
    let f = t.finish(6.0).unwrap();
    assert!(f.final_ping);
    assert_eq!((f.st, f.et), (50.0, 51.0));
    all.push(f);
    check_segments(&all);
}

#[test]
fn pseudo_random_position_streams_never_report_st_after_et() {
    let mut seed: u64 = 0x9e3779b97f4a7c15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..500 {
        let mut t = Tracker::new();
        let mut pings = Vec::new();
        let mut pos = (next() % 5000) as f64;
        let mut wall = 0.0;
        for _ in 0..200 {
            wall += 0.5 + (next() % 30) as f64 / 10.0;
            match next() % 10 {
                0 => pos = (next() % 5000) as f64,       // seek anywhere
                1 => pos -= (next() % 3) as f64,         // small jitter back
                2 => {}                                  // paused / stalled
                _ => pos += (next() % 40) as f64 / 10.0, // play at 0-4x
            }
            if pos < 0.0 {
                pos = 0.0;
            }
            let p = if next() % 15 == 0 { None } else { Some(pos) };
            let paused = match next() % 4 {
                0 => None,
                1 => Some(true),
                _ => Some(false),
            };
            pings.extend(t.tick(wall, p, paused));
        }
        pings.extend(t.finish(wall + 1.0));
        check_segments(&pings);
    }
}

#[test]
fn exit_codes() {
    assert_eq!(syncplay::exit_code(None), 1);
}

#[test]
fn resume_boundaries() {
    assert_eq!(resume_secs(Some(94.99), 1000), Some(944));
    assert_eq!(resume_secs(Some(95.0), 1000), None);
    assert_eq!(resume_secs(Some(f32::INFINITY), 1000), None);
    assert_eq!(resume_secs(Some(0.01), 1000), Some(0));
    assert_eq!(resume_secs(Some(32.0), 7532), Some(2405)); // L5 live: gPrL1ttDWdA 32% of 2:05:32 -> 2405 s
}

#[test]
fn old_library_json_loads_and_round_trips() {
    let old = r#"[{"type":"MiniVideo","data":{"title":"t","id":"dQw4w9WgXcQ","thumbnail_url":"",
        "length":"1:00","views":null,"channel":"c","channel_id":"UC","published":null,
        "timestamp":5,"description":null}},
        {"type":"MiniPlaylist","data":{"title":"p","id":"PLx","channel":"c","channel_id":"UC","video_count":1,"thumbnail_url":""}}]"#;
    let items: Vec<Item> = serde_json::from_str(old).unwrap();
    assert_eq!(items[0].start_env(), "0");
    let reser = serde_json::to_string(&items).unwrap();
    let again: Vec<Item> = serde_json::from_str(&reser).unwrap();
    assert_eq!(again.len(), 2);
    // a CommonVideo cached with watchProgress round-trips
    let v = CommonVideo {
        id: "dQw4w9WgXcQ".into(),
        length: 600,
        watch_progress: Some(50.0),
        ..Default::default()
    };
    let json = serde_json::to_string(&v).unwrap();
    let back: CommonVideo = serde_json::from_str(&json).unwrap();
    assert_eq!(back.watch_progress, Some(50.0));
}
