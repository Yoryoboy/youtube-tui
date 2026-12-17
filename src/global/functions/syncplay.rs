//! `youtube-tui syncplay <video-id|url> [start-seconds] [-- <extra mpv args...>]`
//!
//! Headless command: plays a video in an external mpv and reports the watch progress to YouTube.
//! Targets that are not a single YouTube video (playlists, channels, Invidious links, ...) are
//! handed to a plain `mpv` without syncing anything.
//! The login cookie is a secret: it is only kept in memory, never printed or logged.

use crate::{
    config::*,
    global::{functions::chrome_cookies::load_chrome_youtube_cookie, traits::*},
};
use rand::Rng;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{
        net::UnixStream,
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const USAGE: &str = "Usage: `syncplay {video-id|url} [start-seconds] [-- {mpv args}]`";

const ORIGIN: &str = "https://www.youtube.com";
const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// Used when the `/player` response does not tell the web client version
const FALLBACK_CLIENT_VERSION: &str = "2.20241216.05.00";
/// Hosts that may receive the login cookie, `s.youtube.com` is rewritten to `www.youtube.com`
const PING_HOSTS: [&str; 2] = ["www.youtube.com", "s.youtube.com"];
/// How long mpv gets to quit on its own after syncplay was told to stop
const MPV_GRACE: Duration = Duration::from_secs(1);
/// How long queued pings may still be sent after a signal
const SIGNAL_DRAIN: Duration = Duration::from_secs(3);
/// How long the last pings may take after mpv quit on its own
const EXIT_DRAIN: Duration = Duration::from_secs(15);
/// A position jump bigger than the wall time that passed by more than this is a seek
const SEEK_SLACK_SECS: f64 = 2.0;
const CPN_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Parsed `syncplay` command line
#[derive(Debug, Clone, PartialEq)]
pub struct SyncplayArgs {
    /// The video to sync, empty when `passthrough` is set
    pub video_id: String,
    /// A target that is not a single YouTube video: plain mpv, nothing is synced
    pub passthrough: Option<String>,
    pub start: f64,
    pub mpv_args: Vec<String>,
}

fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Video id of a `watch?v=`, `youtu.be/`, `/embed/` or `/shorts/` YouTube URL
pub fn video_id_from_url(target: &str) -> Option<String> {
    let url = reqwest::Url::parse(target).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let mut segments = url.path_segments()?;
    let id = match url.host_str()?.to_ascii_lowercase().as_str() {
        "youtu.be" => segments.next()?.to_string(),
        "youtube.com"
        | "www.youtube.com"
        | "m.youtube.com"
        | "youtube-nocookie.com"
        | "www.youtube-nocookie.com" => match segments.next()? {
            "watch" => url
                .query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned())?,
            "embed" | "shorts" => segments.next()?.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    is_video_id(&id).then_some(id)
}

/// Arguments of a plain `mpv <target>`, honouring the start position
pub fn passthrough_mpv_args(target: &str, start: f64, extra: &[String]) -> Vec<String> {
    let mut args = vec![target.to_string()];
    if start > 0.0 {
        args.push(format!("--start={start}"));
    }
    args.extend(extra.iter().cloned());
    args
}

/// Parse the arguments following `syncplay`, keeping everything after `--` untouched.
pub fn parse_args(args: &[String]) -> Result<SyncplayArgs, String> {
    let fail = |msg: &str| Err(format!("{msg}\n{USAGE}"));

    let (own, mpv_args) = match args.iter().position(|arg| arg == "--") {
        Some(index) => (&args[..index], args[index + 1..].to_vec()),
        None => (args, Vec::new()),
    };

    let Some(target) = own.first() else {
        return fail("Missing video ID");
    };
    let (video_id, passthrough) = if is_video_id(target) {
        (target.clone(), None)
    } else if target.contains("://") {
        match video_id_from_url(target) {
            Some(id) => (id, None),
            None => (String::new(), Some(target.clone())),
        }
    } else {
        return fail(&format!("Invalid video ID `{target}`"));
    };

    let start = match own.get(1) {
        None => 0.0,
        Some(start) => match start.parse::<f64>() {
            Ok(start) if start.is_finite() && start >= 0.0 => start,
            _ => return fail(&format!("Invalid start position `{start}`")),
        },
    };
    if own.len() > 2 {
        return fail(&format!(
            "Unexpected argument `{}` (pass mpv arguments after `--`)",
            own[2]
        ));
    }

    Ok(SyncplayArgs {
        video_id,
        passthrough,
        start,
        mpv_args,
    })
}

/// What YouTube's authenticated `/player` response tells us about tracking
#[derive(Debug, Clone, PartialEq)]
pub struct Tracking {
    pub playback_url: String,
    pub watchtime_url: String,
    pub length_secs: u64,
    pub client_name: String,
    pub client_version: String,
}

/// Extract the tracking URLs, video length and client name/version from a `/player` response.
pub fn parse_tracking(json: &str) -> Result<Tracking, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| format!("could not parse the player response: {e}"))?;

    let url = |key: &str| {
        value
            .pointer(&format!("/playbackTracking/{key}/baseUrl"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                format!("the player response has no playbackTracking.{key} (not logged in?)")
            })
    };
    let playback_url = url("videostatsPlaybackUrl")?;
    let watchtime_url = url("videostatsWatchtimeUrl")?;

    let length_secs = match value.pointer("/videoDetails/lengthSeconds") {
        Some(Value::String(secs)) => secs.parse::<u64>().ok(),
        Some(other) => other.as_u64(),
        None => None,
    }
    .ok_or("the player response has no videoDetails.lengthSeconds")?;

    // the CSI tracking params carry the client name and version used for this response
    let csi = |key: &str| {
        value
            .pointer("/responseContext/serviceTrackingParams")
            .and_then(Value::as_array)?
            .iter()
            .filter(|service| service.get("service").and_then(Value::as_str) == Some("CSI"))
            .filter_map(|service| service.get("params").and_then(Value::as_array))
            .flatten()
            .find(|param| param.get("key").and_then(Value::as_str) == Some(key))
            .and_then(|param| param.get("value").and_then(Value::as_str))
            .map(str::to_string)
    };

    Ok(Tracking {
        playback_url,
        watchtime_url,
        length_secs,
        client_name: csi("c").unwrap_or_else(|| "WEB".to_string()),
        client_version: csi("cver").unwrap_or_else(|| FALLBACK_CLIENT_VERSION.to_string()),
    })
}

/// SAPISID (or `__Secure-3PAPISID` when missing) out of a `Cookie` header value
pub fn sapisid_from_cookie(cookie: &str) -> Option<&str> {
    let find = |name: &str| {
        cookie.split(';').find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name && !value.is_empty()).then_some(value)
        })
    };
    find("SAPISID").or_else(|| find("__Secure-3PAPISID"))
}

/// `SAPISIDHASH <ts>_<sha1("<ts> <sapisid> https://www.youtube.com")>`
pub fn sapisidhash_header(timestamp: u64, sapisid: &str) -> String {
    let digest = Sha1::digest(format!("{timestamp} {sapisid} {ORIGIN}"));
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("SAPISIDHASH {timestamp}_{hex}")
}

/// Client playback nonce: 16 random chars out of `[A-Za-z0-9-_]`
pub fn generate_cpn() -> String {
    let mut rng = rand::rng();
    (0..16)
        .map(|_| CPN_ALPHABET[rng.random_range(0..CPN_ALPHABET.len())] as char)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PingKind {
    Playback,
    Watchtime,
}

/// A single progress report, before it is turned into a URL
#[derive(Debug, Clone, PartialEq)]
pub struct Ping {
    pub kind: PingKind,
    /// current position
    pub cmt: f64,
    /// watched segment start / end (watchtime only)
    pub st: f64,
    pub et: f64,
    /// real time since playback started
    pub rt: f64,
    pub paused: bool,
    pub final_ping: bool,
}

/// Values that stay the same for the whole session
#[derive(Debug, Clone)]
pub struct PingContext {
    pub cpn: String,
    pub client_name: String,
    pub client_version: String,
    pub length_secs: u64,
}

/// Build the URL of a ping from the tracking `baseUrl`
pub fn build_ping_url(base: &str, ctx: &PingContext, ping: &Ping) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base).map_err(|e| format!("invalid tracking URL: {e}"))?;
    // the cookie goes along with every ping, so it must only ever reach YouTube
    let allowed = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| PING_HOSTS.contains(&host));
    if !allowed {
        return Err(format!(
            "refusing to send progress to `{}`, only {ORIGIN} is trusted",
            url.host_str().unwrap_or("?")
        ));
    }
    if url.host_str() == Some("s.youtube.com") {
        url.set_host(Some("www.youtube.com"))
            .map_err(|e| format!("invalid tracking URL: {e}"))?;
    }

    let mut ours = vec![
        ("ver", "2".to_string()),
        ("cpn", ctx.cpn.clone()),
        ("c", ctx.client_name.clone()),
        ("cver", ctx.client_version.clone()),
        ("cmt", format!("{:.3}", ping.cmt)),
        ("el", "detailpage".to_string()),
        ("len", ctx.length_secs.to_string()),
        ("rt", format!("{:.3}", ping.rt)),
        (
            "state",
            if ping.paused { "paused" } else { "playing" }.to_string(),
        ),
    ];
    if ping.kind == PingKind::Watchtime {
        ours.push(("st", format!("{:.3}", ping.st)));
        ours.push(("et", format!("{:.3}", ping.et)));
    }
    if ping.final_ping {
        ours.push(("final", "1".to_string()));
    }

    // our params replace the ones of the base url (`cmt`, `state`, ...) instead of duplicating them
    let kept = url
        .query_pairs()
        .filter(|(key, _)| {
            !["st", "et", "final"].contains(&key.as_ref())
                && !ours.iter().any(|(ours, _)| *ours == key.as_ref())
        })
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    {
        let mut query = url.query_pairs_mut();
        query.clear();
        query.extend_pairs(kept.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        query.extend_pairs(ours.iter().map(|(k, v)| (*k, v.as_str())));
    }
    Ok(url.into())
}

/// The first regular ping time (seconds) after `secs`: 10, 20, 30, then every 40
fn next_regular_ping(secs: u64) -> u64 {
    match secs {
        0..=9 => 10,
        10..=19 => 20,
        20..=29 => 30,
        _ => 30 + 40 * ((secs - 30) / 40 + 1),
    }
}

/// Decides when a regular watchtime ping is due: at 10, 20 and 30 s, then every 40 s
#[derive(Debug, Clone)]
pub struct Scheduler {
    next: u64,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    pub fn new() -> Self {
        Self { next: 10 }
    }

    /// `secs` is the wall time since playback started
    pub fn due(&mut self, secs: f64) -> bool {
        if secs >= self.next as f64 {
            self.next = next_regular_ping(secs as u64);
            true
        } else {
            false
        }
    }
}

/// Turns polled mpv state into pings
#[derive(Debug, Clone)]
pub struct Tracker {
    scheduler: Scheduler,
    started_at: Option<f64>,
    last_pos: f64,
    /// wall time of the poll that returned `last_pos`
    last_pos_at: f64,
    segment_start: f64,
    paused: bool,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            scheduler: Scheduler::new(),
            started_at: None,
            last_pos: 0.0,
            last_pos_at: 0.0,
            segment_start: 0.0,
            paused: false,
        }
    }

    /// `elapsed` is the wall time since mpv was launched, `pos`/`paused` the polled properties
    pub fn tick(&mut self, elapsed: f64, pos: Option<f64>, paused: Option<bool>) -> Vec<Ping> {
        let Some(started_at) = self.started_at else {
            // playback starts once mpv reports a position
            let Some(pos) = pos else {
                return Vec::new();
            };
            self.started_at = Some(elapsed);
            self.last_pos = pos;
            self.last_pos_at = elapsed;
            self.segment_start = pos;
            self.paused = paused.unwrap_or(false);
            return vec![Ping {
                kind: PingKind::Playback,
                cmt: pos,
                st: pos,
                et: pos,
                rt: 0.0,
                paused: self.paused,
                final_ping: false,
            }];
        };

        let rt = elapsed - started_at;
        let toggled = paused.is_some_and(|paused| paused != self.paused);
        if let Some(paused) = paused {
            self.paused = paused;
        }
        // always advance the schedule, a pause ping also counts as one
        let due = self.scheduler.due(rt);

        if let Some(pos) = pos {
            let moved = pos - self.last_pos;
            let seeked = moved < 0.0 || moved > (elapsed - self.last_pos_at) + SEEK_SLACK_SECS;
            self.last_pos_at = elapsed;
            if seeked {
                // close the segment where it was before the jump, the next one starts at the target
                let closed = self.watchtime(rt, false);
                self.last_pos = pos;
                self.segment_start = pos;
                return vec![closed];
            }
            self.last_pos = pos;
        }

        if !(due || toggled) {
            return Vec::new();
        }
        vec![self.watchtime(rt, false)]
    }

    /// The `final=1` ping for when mpv exits, `None` if playback never started
    pub fn finish(&mut self, elapsed: f64) -> Option<Ping> {
        let started_at = self.started_at?;
        Some(self.watchtime(elapsed - started_at, true))
    }

    fn watchtime(&mut self, rt: f64, final_ping: bool) -> Ping {
        let ping = Ping {
            kind: PingKind::Watchtime,
            cmt: self.last_pos,
            // never report a segment that ends before it starts
            st: self.segment_start.min(self.last_pos),
            et: self.last_pos,
            rt,
            paused: self.paused,
            final_ping,
        };
        self.segment_start = self.last_pos;
        ping
    }
}

/// Value of an mpv IPC reply to `request_id`: `None` for other lines (events, other replies),
/// `Some(None)` for an error reply, `Some(Some(data))` for a successful one
pub fn parse_ipc_reply(line: &str, request_id: u64) -> Option<Option<Value>> {
    let reply: Value = serde_json::from_str(line).ok()?;
    if reply.get("request_id").and_then(Value::as_u64) != Some(request_id) {
        return None;
    }
    if reply.get("error").and_then(Value::as_str) != Some("success") {
        return Some(None);
    }
    Some(reply.get("data").cloned())
}

/// Where the mpv IPC socket lives
pub fn ipc_socket_path(runtime_dir: Option<&str>, tmp: &Path, pid: u32, nonce: u128) -> PathBuf {
    let dir = runtime_dir
        .filter(|dir| !dir.is_empty())
        .map(Path::new)
        .unwrap_or(tmp);
    dir.join(format!("youtube-tui-syncplay-{pid}-{nonce}.sock"))
}

/// Arguments handed to mpv
pub fn mpv_command_args(
    video_id: &str,
    start: f64,
    socket: &Path,
    extra: &[String],
) -> Vec<String> {
    let mut args = vec![
        format!("https://www.youtube.com/watch?v={video_id}"),
        format!("--start={start}"),
        format!("--input-ipc-server={}", socket.display()),
    ];
    args.extend(extra.iter().cloned());
    args
}

// ---- everything below does I/O and is not unit tested ----

/// Read the login cookie of the configured account. The error is safe to print.
fn load_cookie() -> Result<String, String> {
    let config = MainConfig::load(WriteConfig::Dont).map_err(|e| e.to_string())?;
    if config.account.chrome_profile.trim().is_empty() {
        return Err("no YouTube account is set up (`account.chrome_profile` in main.yml)".into());
    }
    load_chrome_youtube_cookie(
        Some(&config.account.chrome_dir),
        &config.account.chrome_profile,
    )
    .map_err(|e| e.to_string())
}

/// Authenticated `/player` request, only the tracking info is kept
async fn fetch_tracking(cookie: &str, video_id: &str) -> Result<Tracking, String> {
    use rustypipe::client::{ClientType, RustyPipe};

    let client = RustyPipe::builder()
        .no_storage()
        // reports would write account responses to the working directory
        .no_reporter()
        .build()
        .map_err(|e| e.to_string())?;
    client
        .user_auth_set_cookie(cookie)
        .await
        .map_err(|e| format!("YouTube rejected the Chrome login cookies: {e}"))?;

    let body = serde_json::json!({
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let response = client
        .query()
        .authenticated()
        .raw(ClientType::Desktop, "player", &body)
        .await
        .map_err(|e| format!("player request failed: {e}"))?;
    parse_tracking(&response)
}

async fn send_ping(
    http: &reqwest::Client,
    cookie: &str,
    video_id: &str,
    url: &str,
) -> Result<(), String> {
    let mut request = http
        .get(url)
        .header("Cookie", cookie)
        .header("Origin", ORIGIN)
        .header("Referer", format!("{ORIGIN}/watch?v={video_id}"))
        .header("User-Agent", USER_AGENT);
    if let Some(sapisid) = sapisid_from_cookie(cookie) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        request = request.header("Authorization", sapisidhash_header(now, sapisid));
    }
    let response = request
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {}", response.status()))
    }
}

/// Warnings of the ping worker. They are only printed once mpv has quit, so they never garble
/// its terminal output.
#[derive(Debug, Clone, Default)]
pub struct Warnings(Arc<Mutex<Vec<String>>>);

impl Warnings {
    pub fn push(&self, warning: impl Into<String>) {
        if let Ok(mut warnings) = self.0.lock() {
            warnings.push(warning.into());
        }
    }

    /// Everything buffered so far, oldest first
    pub fn take(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|mut warnings| std::mem::take(&mut *warnings))
            .unwrap_or_default()
    }
}

/// Fetches the tracking info, then sends the pings it receives, one at a time.
/// Its first failure is buffered as a warning and it never panics the player.
fn ping_worker(cookie: String, video_id: String, pings: mpsc::Receiver<Ping>, warnings: Warnings) {
    let warn = |what: &str| warnings.push(format!("{what}, progress will not be synced"));
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            warn(&format!("could not start the network runtime ({e})"));
            return;
        }
    };

    let setup = runtime.block_on(async {
        let tracking = fetch_tracking(&cookie, &video_id).await?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            // the cookie must never follow a redirect elsewhere
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((tracking, http))
    });
    let (tracking, http) = match setup {
        Ok(setup) => setup,
        Err(e) => {
            warn(&e);
            // keep draining so the player never waits on us
            for _ in pings {}
            return;
        }
    };

    let ctx = PingContext {
        cpn: generate_cpn(),
        client_name: tracking.client_name.clone(),
        client_version: tracking.client_version.clone(),
        length_secs: tracking.length_secs,
    };
    let mut warned = false;
    for ping in pings {
        let base = match ping.kind {
            PingKind::Playback => &tracking.playback_url,
            PingKind::Watchtime => &tracking.watchtime_url,
        };
        let result = match build_ping_url(base, &ctx, &ping) {
            Ok(url) => runtime.block_on(send_ping(&http, &cookie, &video_id, &url)),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            if !warned {
                warned = true;
                warnings.push(format!("a progress ping failed ({e}), playback continues"));
            }
        }
    }
}

/// Blocking client of mpv's JSON IPC socket
struct Ipc {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    next_id: u64,
}

impl Ipc {
    fn connect(socket: &Path) -> Option<Self> {
        let writer = UnixStream::connect(socket).ok()?;
        writer.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        writer
            .set_write_timeout(Some(Duration::from_secs(1)))
            .ok()?;
        let reader = BufReader::new(writer.try_clone().ok()?);
        Some(Self {
            writer,
            reader,
            next_id: 1,
        })
    }

    /// `Err` means the connection is unusable, `Ok(None)` that the property has no value (yet)
    fn property(&mut self, name: &str) -> std::io::Result<Option<Value>> {
        let id = self.next_id;
        self.next_id += 1;
        let command = serde_json::json!({"command": ["get_property", name], "request_id": id});
        writeln!(self.writer, "{command}")?;

        let mut line = String::new();
        loop {
            line.clear();
            if self.reader.read_line(&mut line)? == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            if let Some(reply) = parse_ipc_reply(&line, id) {
                return Ok(reply);
            }
        }
    }
}

/// mpv's exit code, `128 + signal` when it was killed and 1 when its status is unknown
pub fn exit_code(status: Option<ExitStatus>) -> i32 {
    status
        .and_then(|status| {
            status
                .code()
                .or_else(|| status.signal().map(|signal| 128 + signal))
        })
        .unwrap_or(1)
}

fn mpv_start_error(e: std::io::Error) -> i32 {
    eprintln!("syncplay: could not start mpv: {e}");
    if e.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        1
    }
}

/// Plain `mpv <target>`: replaces this process, so there is nothing left to sync or clean up
fn run_passthrough(target: &str, start: f64, extra: &[String]) -> i32 {
    let e = Command::new("mpv")
        .args(passthrough_mpv_args(target, start, extra))
        .exec();
    mpv_start_error(e)
}

/// Lets mpv quit on its own for a moment (it usually got the same signal), then kills it
fn stop_mpv(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + MPV_GRACE;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    child.wait().ok()
}

/// Runs the `syncplay` command with the arguments following it, returns the exit code
pub fn run(args: &[String]) -> i32 {
    let args = match parse_args(args) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if let Some(target) = &args.passthrough {
        return run_passthrough(target, args.start, &args.mpv_args);
    }

    // loaded before mpv takes over the terminal, so the warning does not garble its output
    let cookie = match load_cookie() {
        Ok(cookie) => Some(cookie),
        Err(e) => {
            eprintln!("syncplay: warning: {e}, progress will not be synced");
            None
        }
    };

    // SIGINT, SIGTERM and SIGHUP only set the number of the signal, the loop below does the work
    let signal = Arc::new(AtomicUsize::new(0));
    for number in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        let _ = signal_hook::flag::register_usize(number, Arc::clone(&signal), number as usize);
    }

    let socket = ipc_socket_path(
        std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        &std::env::temp_dir(),
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    let mut child = match Command::new("mpv")
        .args(mpv_command_args(
            &args.video_id,
            args.start,
            &socket,
            &args.mpv_args,
        ))
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return mpv_start_error(e),
    };
    let started = Instant::now();

    let warnings = Warnings::default();
    let (pings, worker_done) = match cookie {
        Some(cookie) => {
            let (tx, rx) = mpsc::channel();
            let (done_tx, done_rx) = mpsc::channel::<()>();
            let video_id = args.video_id.clone();
            let worker_warnings = warnings.clone();
            thread::spawn(move || {
                ping_worker(cookie, video_id, rx, worker_warnings);
                let _ = done_tx.send(());
            });
            (Some(tx), Some(done_rx))
        }
        None => (None, None),
    };

    let mut tracker = Tracker::new();
    let mut ipc: Option<Ipc> = None;
    let mut last_poll: Option<Instant> = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => {
                eprintln!("syncplay: lost track of mpv: {e}");
                break child.wait().ok();
            }
        }
        if signal.load(Ordering::SeqCst) != 0 {
            break stop_mpv(&mut child);
        }

        if let Some(pings) = &pings {
            if last_poll.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                last_poll = Some(Instant::now());
                if ipc.is_none() {
                    ipc = Ipc::connect(&socket);
                }
                if let Some(connection) = &mut ipc {
                    let polled = (|| {
                        let pos = connection.property("time-pos")?.and_then(|v| v.as_f64());
                        let paused = connection.property("pause")?.and_then(|v| v.as_bool());
                        Ok::<_, std::io::Error>((pos, paused))
                    })();
                    match polled {
                        Ok((pos, paused)) => {
                            for ping in tracker.tick(started.elapsed().as_secs_f64(), pos, paused) {
                                let _ = pings.send(ping);
                            }
                        }
                        // mpv is going away or not ready, reconnect on the next poll
                        Err(_) => ipc = None,
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    };
    let signalled = signal.load(Ordering::SeqCst);

    // the last position we saw goes out as the final ping, then the queue gets a bounded time to drain
    if let Some(pings) = pings {
        if let Some(ping) = tracker.finish(started.elapsed().as_secs_f64()) {
            let _ = pings.send(ping);
        }
        drop(pings);
    }
    if let Some(done) = worker_done {
        let drain = if signalled != 0 {
            SIGNAL_DRAIN
        } else {
            EXIT_DRAIN
        };
        let _ = done.recv_timeout(drain);
    }
    let _ = fs::remove_file(&socket);
    for warning in warnings.take() {
        eprintln!("syncplay: warning: {warning}");
    }

    if signalled != 0 {
        128 + signalled as i32
    } else {
        exit_code(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    // ---- parse_args ----

    #[test]
    fn parses_id_start_and_passthrough() {
        let args = parse_args(&strs(&["dQw4w9WgXcQ", "973", "--", "--no-video"])).unwrap();
        assert_eq!(
            args,
            SyncplayArgs {
                video_id: "dQw4w9WgXcQ".into(),
                passthrough: None,
                start: 973.0,
                mpv_args: strs(&["--no-video"]),
            }
        );
    }

    #[test]
    fn start_is_optional_and_defaults_to_zero() {
        let args = parse_args(&strs(&["dQw4w9WgXcQ"])).unwrap();
        assert_eq!(args.start, 0.0);
        assert!(args.mpv_args.is_empty());
        let args = parse_args(&strs(&["dQw4w9WgXcQ", "--", "--no-video"])).unwrap();
        assert_eq!(args.start, 0.0);
        assert_eq!(args.mpv_args, strs(&["--no-video"]));
    }

    #[test]
    fn passthrough_keeps_quoting_spaces_and_later_dashes() {
        let extra = strs(&["--title=my video", "--", "a b", ""]);
        let mut all = strs(&["dQw4w9WgXcQ", "12.5", "--"]);
        all.extend(extra.clone());
        let args = parse_args(&all).unwrap();
        assert_eq!(args.start, 12.5);
        assert_eq!(args.mpv_args, extra);
    }

    #[test]
    fn rejects_bad_input_with_usage() {
        for bad in [
            strs(&[]),
            strs(&["short"]),
            strs(&["--no-video"]),
            strs(&["dQw4w9WgXcQ", "abc"]),
            strs(&["dQw4w9WgXcQ", "-5"]),
            strs(&["dQw4w9WgXcQ", "NaN"]),
            strs(&["dQw4w9WgXcQ", "10", "--no-video"]),
            strs(&["dQw4w9WgXcQ", "10", "20"]),
        ] {
            let err = parse_args(&bad).unwrap_err();
            assert!(err.contains(USAGE), "{bad:?}: {err}");
        }
    }

    // ---- parse_tracking ----

    const PLAYER: &str = r#"{
        "responseContext": {"serviceTrackingParams": [
            {"service": "GFEEDBACK", "params": [{"key": "c", "value": "nope"}]},
            {"service": "CSI", "params": [
                {"key": "yt_li", "value": "1"},
                {"key": "c", "value": "WEB"},
                {"key": "cver", "value": "2.20250101.00.00"}
            ]}
        ]},
        "playbackTracking": {
            "videostatsPlaybackUrl": {"baseUrl": "https://s.youtube.com/api/stats/playback?docid=abc&ei=E"},
            "videostatsWatchtimeUrl": {"baseUrl": "https://s.youtube.com/api/stats/watchtime?docid=abc&ei=E"}
        },
        "videoDetails": {"videoId": "abc", "lengthSeconds": "212"}
    }"#;

    #[test]
    fn parses_tracking_from_player_json() {
        let t = parse_tracking(PLAYER).unwrap();
        assert_eq!(
            t.playback_url,
            "https://s.youtube.com/api/stats/playback?docid=abc&ei=E"
        );
        assert_eq!(
            t.watchtime_url,
            "https://s.youtube.com/api/stats/watchtime?docid=abc&ei=E"
        );
        assert_eq!(t.length_secs, 212);
        assert_eq!(t.client_name, "WEB");
        assert_eq!(t.client_version, "2.20250101.00.00");
    }

    #[test]
    fn tracking_client_falls_back_when_response_context_is_missing() {
        let json = r#"{
            "playbackTracking": {
                "videostatsPlaybackUrl": {"baseUrl": "https://s.youtube.com/p"},
                "videostatsWatchtimeUrl": {"baseUrl": "https://s.youtube.com/w"}
            },
            "videoDetails": {"lengthSeconds": 90}
        }"#;
        let t = parse_tracking(json).unwrap();
        assert_eq!(t.length_secs, 90);
        assert_eq!(t.client_name, "WEB");
        assert!(!t.client_version.is_empty());
    }

    #[test]
    fn tracking_errors_when_urls_are_missing() {
        let err = parse_tracking(r#"{"videoDetails":{"lengthSeconds":"5"}}"#).unwrap_err();
        assert!(err.contains("videostatsPlaybackUrl"), "{err}");
        let err = parse_tracking("not json").unwrap_err();
        assert!(err.contains("player"), "{err}");
    }

    // ---- sapisid / sapisidhash ----

    #[test]
    fn sapisid_is_read_from_the_cookie_header() {
        let cookie = "APISID=no; SAPISID=abc/123; __Secure-3PAPISID=other; SID=x";
        assert_eq!(sapisid_from_cookie(cookie), Some("abc/123"));
    }

    #[test]
    fn sapisid_falls_back_to_secure_3papisid() {
        assert_eq!(
            sapisid_from_cookie("APISID=no; __Secure-3PAPISID=fallback; SID=x"),
            Some("fallback")
        );
        assert_eq!(sapisid_from_cookie("APISID=no; SID=x"), None);
        assert_eq!(sapisid_from_cookie(""), None);
    }

    #[test]
    fn sapisidhash_has_the_expected_format() {
        // sha1("1700000000 SAPISIDVALUE https://www.youtube.com")
        assert_eq!(
            sapisidhash_header(1_700_000_000, "SAPISIDVALUE"),
            "SAPISIDHASH 1700000000_6ce73b46fb719875724a60dde8bd234c64a83f85"
        );
    }

    // ---- cpn ----

    #[test]
    fn cpn_is_16_chars_from_the_url_safe_alphabet() {
        for _ in 0..200 {
            let cpn = generate_cpn();
            assert_eq!(cpn.len(), 16);
            assert!(
                cpn.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "{cpn}"
            );
        }
        assert_ne!(generate_cpn(), generate_cpn());
    }

    // ---- build_ping_url ----

    fn ctx() -> PingContext {
        PingContext {
            cpn: "ABCDEFGHIJKLMNOP".into(),
            client_name: "WEB".into(),
            client_version: "2.20250101.00.00".into(),
            length_secs: 212,
        }
    }

    fn query(url: &str) -> Vec<(String, String)> {
        reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn get<'a>(q: &'a [(String, String)], key: &str) -> Vec<&'a str> {
        q.iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    #[test]
    fn playback_ping_url_rewrites_host_and_adds_common_params() {
        let ping = Ping {
            kind: PingKind::Playback,
            cmt: 973.0,
            st: 973.0,
            et: 973.0,
            rt: 0.5,
            paused: false,
            final_ping: false,
        };
        let url = build_ping_url(
            "https://s.youtube.com/api/stats/playback?docid=abc&ei=E",
            &ctx(),
            &ping,
        )
        .unwrap();
        assert!(
            url.starts_with("https://www.youtube.com/api/stats/playback?"),
            "{url}"
        );
        let q = query(&url);
        assert_eq!(get(&q, "docid"), ["abc"]);
        assert_eq!(get(&q, "ei"), ["E"]);
        assert_eq!(get(&q, "ver"), ["2"]);
        assert_eq!(get(&q, "cpn"), ["ABCDEFGHIJKLMNOP"]);
        assert_eq!(get(&q, "c"), ["WEB"]);
        assert_eq!(get(&q, "cver"), ["2.20250101.00.00"]);
        assert_eq!(get(&q, "cmt"), ["973.000"]);
        assert_eq!(get(&q, "el"), ["detailpage"]);
        assert_eq!(get(&q, "len"), ["212"]);
        assert_eq!(get(&q, "rt"), ["0.500"]);
        assert_eq!(get(&q, "state"), ["playing"]);
        assert!(get(&q, "st").is_empty() && get(&q, "et").is_empty());
        assert!(get(&q, "final").is_empty());
    }

    #[test]
    fn watchtime_ping_url_has_segment_state_and_final() {
        let ping = Ping {
            kind: PingKind::Watchtime,
            cmt: 1003.25,
            st: 983.0,
            et: 1003.25,
            rt: 30.0,
            paused: true,
            final_ping: true,
        };
        let url = build_ping_url(
            "https://s.youtube.com/api/stats/watchtime?docid=abc&cmt=1&state=old",
            &ctx(),
            &ping,
        )
        .unwrap();
        let q = query(&url);
        assert_eq!(get(&q, "st"), ["983.000"]);
        assert_eq!(get(&q, "et"), ["1003.250"]);
        assert_eq!(get(&q, "state"), ["paused"]);
        assert_eq!(get(&q, "final"), ["1"]);
        // params already present in the base url are replaced, not duplicated
        assert_eq!(get(&q, "cmt"), ["1003.250"]);
    }

    #[test]
    fn ping_url_rejects_garbage_base() {
        let ping = Ping {
            kind: PingKind::Playback,
            cmt: 0.0,
            st: 0.0,
            et: 0.0,
            rt: 0.0,
            paused: false,
            final_ping: false,
        };
        assert!(build_ping_url("not a url", &ctx(), &ping).is_err());
    }

    // ---- scheduler ----

    #[test]
    fn scheduler_pings_at_10_20_30_then_every_40() {
        let mut s = Scheduler::new();
        let mut due = Vec::new();
        for tenth in 0..=1600 {
            let secs = tenth as f64 / 10.0;
            if s.due(secs) {
                due.push(secs);
            }
        }
        assert_eq!(due, [10.0, 20.0, 30.0, 70.0, 110.0, 150.0]);
    }

    #[test]
    fn scheduler_catches_up_once_after_a_stall() {
        let mut s = Scheduler::new();
        assert!(!s.due(9.9));
        assert!(s.due(75.0));
        assert!(!s.due(75.5));
        assert!(!s.due(109.0));
        assert!(s.due(110.0));
    }

    // ---- tracker ----

    #[test]
    fn tracker_sends_nothing_until_position_is_known() {
        let mut t = Tracker::new();
        assert!(t.tick(1.0, None, None).is_empty());
        assert!(t.finish(2.0).is_none());
    }

    #[test]
    fn tracker_playback_then_scheduled_watchtime_segments() {
        let mut t = Tracker::new();
        let first = t.tick(1.0, Some(973.0), Some(false));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, PingKind::Playback);
        assert_eq!(first[0].cmt, 973.0);
        assert!(!first[0].paused);
        assert_eq!(first[0].rt, 0.0);

        assert!(t.tick(5.0, Some(977.0), Some(false)).is_empty());
        let w = t.tick(11.0, Some(983.0), Some(false));
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].kind, PingKind::Watchtime);
        assert_eq!((w[0].st, w[0].et, w[0].cmt), (973.0, 983.0, 983.0));
        assert_eq!(w[0].rt, 10.0);
        assert!(!w[0].final_ping);

        let w = t.tick(21.0, Some(993.0), Some(false));
        assert_eq!((w[0].st, w[0].et), (983.0, 993.0));
    }

    #[test]
    fn tracker_pings_on_pause_toggle() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(10.0), Some(false));
        let w = t.tick(3.0, Some(12.0), Some(true));
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].kind, PingKind::Watchtime);
        assert!(w[0].paused);
        assert_eq!((w[0].st, w[0].et), (10.0, 12.0));
        assert!(t.tick(4.0, Some(12.0), Some(true)).is_empty());
        let w = t.tick(6.0, Some(12.0), Some(false));
        assert_eq!(w.len(), 1);
        assert!(!w[0].paused);
        assert_eq!((w[0].st, w[0].et), (12.0, 12.0));
    }

    #[test]
    fn tracker_scheduled_and_pause_in_same_tick_sends_one_ping() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(0.0), Some(false));
        let w = t.tick(11.0, Some(10.0), Some(true));
        assert_eq!(w.len(), 1);
        assert!(w[0].paused);
    }

    #[test]
    fn tracker_final_ping_uses_last_known_position() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(100.0), Some(false));
        t.tick(4.0, Some(103.0), Some(false));
        // mpv is gone, position can no longer be read
        assert!(t.tick(5.0, None, None).is_empty());
        let f = t.finish(5.0).unwrap();
        assert_eq!(f.kind, PingKind::Watchtime);
        assert!(f.final_ping);
        assert_eq!((f.st, f.et, f.cmt), (100.0, 103.0, 103.0));
        assert_eq!(f.rt, 4.0);
    }

    // ---- ipc / mpv ----

    #[test]
    fn ipc_reply_matching() {
        assert_eq!(
            parse_ipc_reply(r#"{"data":12.5,"request_id":7,"error":"success"}"#, 7),
            Some(Some(serde_json::json!(12.5)))
        );
        assert_eq!(
            parse_ipc_reply(r#"{"data":false,"request_id":8,"error":"success"}"#, 8),
            Some(Some(serde_json::json!(false)))
        );
        assert_eq!(
            parse_ipc_reply(r#"{"request_id":7,"error":"property unavailable"}"#, 7),
            Some(None)
        );
        // events and replies for other requests are skipped
        assert_eq!(parse_ipc_reply(r#"{"event":"pause"}"#, 7), None);
        assert_eq!(
            parse_ipc_reply(r#"{"data":1,"request_id":9,"error":"success"}"#, 7),
            None
        );
        assert_eq!(parse_ipc_reply("garbage", 7), None);
    }

    #[test]
    fn socket_path_prefers_runtime_dir_and_is_unique() {
        let tmp = Path::new("/tmp");
        let a = ipc_socket_path(Some("/run/user/1000"), tmp, 42, 1);
        assert_eq!(a.parent().unwrap(), Path::new("/run/user/1000"));
        let b = ipc_socket_path(Some("/run/user/1000"), tmp, 42, 2);
        let c = ipc_socket_path(Some("/run/user/1000"), tmp, 43, 1);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(ipc_socket_path(None, tmp, 42, 1).parent().unwrap(), tmp);
        assert_eq!(ipc_socket_path(Some(""), tmp, 42, 1).parent().unwrap(), tmp);
    }

    #[test]
    fn mpv_args_keep_extra_args_intact() {
        let extra = strs(&["--no-video", "--title=a b"]);
        let args = mpv_command_args("dQw4w9WgXcQ", 973.0, Path::new("/run/s.sock"), &extra);
        assert_eq!(
            args,
            strs(&[
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "--start=973",
                "--input-ipc-server=/run/s.sock",
                "--no-video",
                "--title=a b",
            ])
        );
        let args = mpv_command_args("dQw4w9WgXcQ", 12.5, Path::new("/s"), &[]);
        assert_eq!(args[1], "--start=12.5");
    }

    // ---- targets: ids and URLs ----

    const ID: &str = "dQw4w9WgXcQ";

    #[test]
    fn extracts_the_id_of_every_youtube_video_url_shape() {
        for url in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com/watch?v=dQw4w9WgXcQ",
            "http://youtube.com/watch?v=dQw4w9WgXcQ",
            "https://m.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?feature=share&v=dQw4w9WgXcQ&t=42s",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PLabc",
            "https://youtu.be/dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?t=42",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://youtube.com/shorts/dQw4w9WgXcQ/",
        ] {
            assert_eq!(video_id_from_url(url).as_deref(), Some(ID), "{url}");
        }
    }

    #[test]
    fn other_urls_have_no_video_id() {
        for url in [
            "https://www.youtube.com/playlist?list=PLabcdefghijk",
            "https://www.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw/videos",
            "https://www.youtube.com/@somebody/videos",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/embed/",
            "https://invidious.example.com/watch?v=dQw4w9WgXcQ",
            "https://notyoutube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "ftp://youtube.com/watch?v=dQw4w9WgXcQ",
            "not a url",
            "dQw4w9WgXcQ",
        ] {
            assert_eq!(video_id_from_url(url), None, "{url}");
        }
    }

    #[test]
    fn parse_args_accepts_a_video_url_like_an_id() {
        let args = parse_args(&strs(&[
            "https://youtu.be/dQw4w9WgXcQ?t=5",
            "973",
            "--",
            "--no-video",
        ]))
        .unwrap();
        assert_eq!(args.video_id, ID);
        assert_eq!(args.passthrough, None);
        assert_eq!(args.start, 973.0);
        assert_eq!(args.mpv_args, strs(&["--no-video"]));
        // a bare id is never a passthrough either
        assert_eq!(parse_args(&strs(&[ID])).unwrap().passthrough, None);
    }

    #[test]
    fn parse_args_passes_other_targets_through_to_mpv() {
        for target in [
            "https://www.youtube.com/playlist?list=PLabcdefghijk",
            "https://www.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw/videos",
            "https://invidious.example.com/watch?v=dQw4w9WgXcQ",
        ] {
            let args = parse_args(&strs(&[target, "30", "--", "--no-video"])).unwrap();
            assert_eq!(args.passthrough.as_deref(), Some(target));
            assert_eq!(args.start, 30.0);
            assert_eq!(args.mpv_args, strs(&["--no-video"]));
        }
        // still validated: not an id, not a URL
        assert!(parse_args(&strs(&["nope"])).is_err());
    }

    #[test]
    fn passthrough_runs_plain_mpv_with_start_and_extra_args() {
        let extra = strs(&["--no-video", "--title=a b"]);
        assert_eq!(
            passthrough_mpv_args("https://example.com/list", 30.0, &extra),
            strs(&[
                "https://example.com/list",
                "--start=30",
                "--no-video",
                "--title=a b"
            ])
        );
        // no start given (or 0): nothing added, and never an IPC socket
        assert_eq!(
            passthrough_mpv_args("https://example.com/list", 0.0, &[]),
            strs(&["https://example.com/list"])
        );
    }

    // ---- ping host allowlist ----

    fn watchtime_ping() -> Ping {
        Ping {
            kind: PingKind::Watchtime,
            cmt: 1.0,
            st: 0.0,
            et: 1.0,
            rt: 1.0,
            paused: false,
            final_ping: false,
        }
    }

    #[test]
    fn pings_only_go_to_youtube_hosts_over_https() {
        for base in [
            "https://www.youtube.com/api/stats/watchtime?docid=a",
            "https://s.youtube.com/api/stats/watchtime?docid=a",
        ] {
            let url = build_ping_url(base, &ctx(), &watchtime_ping()).unwrap();
            assert!(
                url.starts_with("https://www.youtube.com/api/stats/watchtime?"),
                "{url}"
            );
        }
        for base in [
            "https://evil.example.com/api/stats/watchtime",
            "https://www.youtube.com.evil.example/api",
            "https://s.youtube.com.evil.example/api",
            "https://www.youtube.com@evil.example/api",
            "https://youtube.com/api",
            "https://m.youtube.com/api",
            "https://notyoutube.com/api",
            "http://www.youtube.com/api/stats/watchtime",
            "http://s.youtube.com/api/stats/watchtime",
            "https://www.youtube.com:8443/api",
            "https://user:pass@www.youtube.com/api",
            "ftp://www.youtube.com/api",
        ] {
            assert!(
                build_ping_url(base, &ctx(), &watchtime_ping()).is_err(),
                "{base}"
            );
        }
    }

    // ---- seeks ----

    #[test]
    fn tracker_forward_seek_closes_the_segment_before_the_jump() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(100.0), Some(false));
        assert!(t.tick(2.0, Some(101.0), Some(false)).is_empty());
        // 1 s later the position is 599 s further: a seek
        let w = t.tick(3.0, Some(700.0), Some(false));
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].kind, PingKind::Watchtime);
        assert_eq!((w[0].st, w[0].et, w[0].cmt), (100.0, 101.0, 101.0));
        assert!(!w[0].final_ping);
        // the next segment starts at the new position
        let w = t.tick(11.0, Some(708.0), Some(false));
        assert_eq!((w[0].st, w[0].et), (700.0, 708.0));
    }

    #[test]
    fn tracker_backward_seek_never_sends_st_after_et() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(500.0), Some(false));
        t.tick(2.0, Some(501.0), Some(false));
        let w = t.tick(3.0, Some(20.0), Some(false));
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].st, w[0].et), (500.0, 501.0));
        let w = t.tick(11.0, Some(28.0), Some(false));
        assert_eq!((w[0].st, w[0].et), (20.0, 28.0));
        // and the final ping after a seek is still ordered
        t.tick(12.0, Some(29.0), Some(false));
        let f = t.finish(13.0).unwrap();
        assert!(f.st <= f.et, "{f:?}");
        assert_eq!((f.st, f.et), (28.0, 29.0));
    }

    #[test]
    fn tracker_seek_right_after_the_start_has_a_valid_segment() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(300.0), Some(false));
        let w = t.tick(2.0, Some(10.0), Some(false));
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].st, w[0].et), (300.0, 300.0));
        let f = t.finish(3.0).unwrap();
        assert_eq!((f.st, f.et), (10.0, 10.0));
    }

    #[test]
    fn tracker_normal_play_pause_and_small_gaps_are_not_seeks() {
        let mut t = Tracker::new();
        t.tick(1.0, Some(0.0), Some(false));
        // 2 s of media in 1 s of wall time (2x speed) is within the slack
        assert!(t.tick(2.0, Some(2.0), Some(false)).is_empty());
        // polling stalled for 5 s, media advanced the same
        assert!(t.tick(7.0, Some(7.0), Some(false)).is_empty());
        // paused: position stays put
        let w = t.tick(8.0, Some(7.0), Some(true));
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].st, w[0].et), (0.0, 7.0));
        assert!(t.tick(9.0, Some(7.0), Some(true)).is_empty());
    }

    // ---- exit code ----

    #[test]
    fn exit_code_follows_mpv_and_is_1_when_unknown() {
        assert_eq!(exit_code(Some(ExitStatus::from_raw(0))), 0);
        assert_eq!(exit_code(Some(ExitStatus::from_raw(3 << 8))), 3);
        // killed by SIGKILL
        assert_eq!(exit_code(Some(ExitStatus::from_raw(9))), 137);
        assert_eq!(exit_code(None), 1);
    }

    // ---- warnings ----

    #[test]
    fn warnings_are_buffered_in_order_until_taken() {
        let warnings = Warnings::default();
        let shared = warnings.clone();
        shared.push("first");
        warnings.push(String::from("second"));
        assert_eq!(warnings.take(), strs(&["first", "second"]));
        assert!(warnings.take().is_empty());
    }
}
