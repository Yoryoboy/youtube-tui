use crossterm::event::{KeyCode, KeyEvent};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use typemap::Key;

use crate::global::{structs::*, traits::ConfigTrait};

use super::serde::KeyCodeSerde;

#[derive(Clone)]
pub struct CommandBindings {
    pub global: HashMap<KeyCode, HashMap<u8, String>>,
    pub search: HashMap<KeyCode, HashMap<u8, String>>,
    pub popular: HashMap<KeyCode, HashMap<u8, String>>,
    pub trending: HashMap<KeyCode, HashMap<u8, String>>,
    pub video: HashMap<KeyCode, HashMap<u8, String>>,
    pub playlist: HashMap<KeyCode, HashMap<u8, String>>,
    pub channel_main: HashMap<KeyCode, HashMap<u8, String>>,
    pub channel_videos: HashMap<KeyCode, HashMap<u8, String>>,
    pub channel_playlists: HashMap<KeyCode, HashMap<u8, String>>,
    pub watchhistory: HashMap<KeyCode, HashMap<u8, String>>,
    pub feed: HashMap<KeyCode, HashMap<u8, String>>,
    pub libray: HashMap<KeyCode, HashMap<u8, String>>,
}

impl Key for CommandBindings {
    type Value = Self;
}

impl CommandBindings {
    pub fn get_command(&self, key: &KeyEvent, page: &Page) -> String {
        let mut out = String::new();

        if let Some(command) = get_command(key, &self.global) {
            out.push_str(command);
        }

        let command = match page {
            Page::Search(_) => get_command(key, &self.search),
            Page::MainMenu(MainMenuPage::Trending) => get_command(key, &self.trending),
            Page::MainMenu(MainMenuPage::Popular) => get_command(key, &self.popular),
            Page::MainMenu(MainMenuPage::History) => get_command(key, &self.watchhistory),
            // account pages list videos and channels like the library does
            Page::MainMenu(
                MainMenuPage::Library
                | MainMenuPage::YtFeed
                | MainMenuPage::YtHistory
                | MainMenuPage::YtSubs
                | MainMenuPage::WatchLater,
            ) => get_command(key, &self.libray),
            Page::Feed => get_command(key, &self.feed),
            Page::SingleItem(SingleItemPage::Video(_)) => get_command(key, &self.video),
            Page::SingleItem(SingleItemPage::Playlist(_)) => get_command(key, &self.playlist),
            Page::ChannelDisplay(ChannelDisplayPage {
                r#type: ChannelDisplayPageType::Main,
                ..
            }) => get_command(key, &self.channel_main),
            Page::ChannelDisplay(ChannelDisplayPage {
                r#type: ChannelDisplayPageType::Videos,
                ..
            }) => get_command(key, &self.channel_videos),
            Page::ChannelDisplay(ChannelDisplayPage {
                r#type: ChannelDisplayPageType::Playlists,
                ..
            }) => get_command(key, &self.channel_playlists),
        };

        if let Some(command) = command {
            if !out.is_empty() {
                out.push_str("&&");
            }
            out.push_str(command);
        }

        out
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CommandBindingsSerde {
    #[serde(default = "global_default")]
    pub global: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "search_default")]
    pub search: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "popular_default")]
    pub popular: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "trending_default")]
    pub trending: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "video_default")]
    pub video: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "playlist_default")]
    pub playlist: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "channel_main_default")]
    pub channel_main: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "channel_videos_default")]
    pub channel_videos: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "channel_playlists_default")]
    pub channel_playlists: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "watchhistory_default")]
    pub watchhistory: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "feed_default")]
    pub feed: HashMap<KeyCodeSerde, HashMap<u8, String>>,
    #[serde(default = "library_default")]
    pub library: HashMap<KeyCodeSerde, HashMap<u8, String>>,
}

impl ConfigTrait for CommandBindingsSerde {
    const LABEL: &'static str = "commandbindings";
}

impl CommandBindingsSerde {
    pub fn into(self) -> Option<CommandBindings> {
        Some(CommandBindings {
            global: de_serde(self.global)?,
            search: de_serde(self.search)?,
            popular: de_serde(self.popular)?,
            channel_main: de_serde(self.channel_main)?,
            channel_videos: de_serde(self.channel_videos)?,
            channel_playlists: de_serde(self.channel_playlists)?,
            playlist: de_serde(self.playlist)?,
            video: de_serde(self.video)?,
            trending: de_serde(self.trending)?,
            watchhistory: de_serde(self.watchhistory)?,
            feed: de_serde(self.feed)?,
            libray: de_serde(self.library)?,
        })
    }
}

impl Default for CommandBindingsSerde {
    fn default() -> Self {
        Self {
            global: global_default(),
            search: search_default(),
            popular: popular_default(),
            channel_main: channel_main_default(),
            channel_videos: channel_videos_default(),
            channel_playlists: channel_playlists_default(),
            playlist: playlist_default(),
            video: video_default(),
            trending: trending_default(),
            watchhistory: watchhistory_default(),
            feed: feed_default(),
            library: library_default(),
        }
    }
}

fn de_serde(
    original: HashMap<KeyCodeSerde, HashMap<u8, String>>,
) -> Option<HashMap<KeyCode, HashMap<u8, String>>> {
    let mut out = HashMap::new();

    // simply loops over the serde hashmap and insert them into the new one
    for (keycodeserde, map) in original.into_iter() {
        out.insert(keycodeserde.to_keycode()?, map);
    }

    Some(out)
}

fn get_command<'a>(
    key: &'a KeyEvent,
    map: &'a HashMap<KeyCode, HashMap<u8, String>>,
) -> Option<&'a str> {
    Some(map.get(&key.code)?.get(&key.modifiers.bits())?)
}

// default functions

/// Returns the appropriate quote character for shell commands on the current platform.
#[cfg(target_os = "windows")]
const Q: &str = "\"";
#[cfg(not(target_os = "windows"))]
const Q: &str = "'";

/// `p`: play a video in mpv through `youtube-tui syncplay`, which resumes it and reports the
/// progress to YouTube. `url` and `start` are the names of the envs to read, `start` is `None`
/// on pages that do not set one (playback then starts from the beginning).
/// `youtube-tui` is looked up in `PATH`.
fn video_binding(url: &str, start: Option<&str>) -> (KeyCodeSerde, HashMap<u8, String>) {
    let start = start.map_or(String::new(), |start| format!(" ${{{start}}}"));
    (
        KeyCodeSerde::Char('p'),
        HashMap::from([(
            2,
            format!("parrun youtube-tui syncplay {Q}${{{url}}}{Q}{start}"),
        )]),
    )
}

/// `a`: like `p`, audio only in a terminal
fn audio_binding(url: &str, start: Option<&str>) -> (KeyCodeSerde, HashMap<u8, String>) {
    let start = start.map_or(String::new(), |start| format!(" ${{{start}}}"));
    (
        KeyCodeSerde::Char('a'),
        HashMap::from([(
            2,
            format!(
                "parrun ${{terminal-emulator}} youtube-tui syncplay {Q}${{{url}}}{Q}{start} -- --no-video"
            ),
        )]),
    )
}

fn global_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        (
            KeyCodeSerde::Char('f'),
            HashMap::from([(2, format!("run ${{browser}} {Q}${{url}}{Q}"))]),
        ),
        (
            KeyCodeSerde::Char('c'),
            HashMap::from([(2, String::from("cp ${url}"))]),
        ),
        (
            KeyCodeSerde::Char('y'),
            HashMap::from([(0, String::from("cp ${url}"))]),
        ),
        (
            KeyCodeSerde::Char(' '),
            HashMap::from([(0, String::from("tpause ;; echo mpv Player pause toggled"))]),
        ),
        (
            KeyCodeSerde::KeyVariants(super::serde::KeyVariantsSerde::Left),
            HashMap::from([
                (
                    2,
                    String::from("mpv seek -5 ;; echo mpv Rewinded 5 seconds"),
                ),
                (3, String::from("back ;; echo mpv Unskipped")),
            ]),
        ),
        (
            KeyCodeSerde::KeyVariants(super::serde::KeyVariantsSerde::Right),
            HashMap::from([
                (
                    2,
                    String::from("mpv seek 5 ;; echo mpv Fast forwarded 5 seconds"),
                ),
                (3, String::from("next ;; echo mpv Skipped")),
            ]),
        ),
    ])
}

fn search_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", Some("hover-start")),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", Some("hover-start")),
    ])
}

fn channel_main_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::default()
}

fn channel_playlists_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", None),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", None),
    ])
}

fn channel_videos_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", None),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", None),
    ])
}

fn playlist_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", None),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", None),
    ])
}

fn popular_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", Some("hover-start")),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", Some("hover-start")),
    ])
}

fn trending_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", Some("hover-start")),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", Some("hover-start")),
    ])
}

fn video_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::new()
}

fn watchhistory_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", Some("hover-start")),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", Some("hover-start")),
    ])
}

fn feed_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-video-url", Some("hover-video-start")),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-channel-url}}/videos{Q} --no-video --loop-playlist=inf --shuffle"))])),
        (KeyCodeSerde::Char('P'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-channel-url}}/videos{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-video-url", Some("hover-video-start")),
    ])
}

fn library_default() -> HashMap<KeyCodeSerde, HashMap<u8, String>> {
    HashMap::from([
        audio_binding("hover-url", Some("hover-start")),
        (KeyCodeSerde::Char('A'), HashMap::from([(1, format!("parrun ${{terminal-emulator}} mpv {Q}${{hover-url}}{Q} --no-video --loop-playlist=inf --shuffle"))])),
        video_binding("hover-url", Some("hover-start")),
    ])
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    fn binding(map: &HashMap<KeyCodeSerde, HashMap<u8, String>>, key: char, modifiers: u8) -> &str {
        map.get(&KeyCodeSerde::Char(key))
            .and_then(|modifiers_map| modifiers_map.get(&modifiers))
            .unwrap_or_else(|| panic!("no binding for `{key}`"))
    }

    const P_START: &str = "parrun youtube-tui syncplay '${hover-url}' ${hover-start}";
    const A_START: &str =
        "parrun ${terminal-emulator} youtube-tui syncplay '${hover-url}' ${hover-start} -- --no-video";

    #[test]
    fn item_list_pages_resume_from_hover_start() {
        for (page, map) in [
            ("search", search_default()),
            ("popular", popular_default()),
            ("trending", trending_default()),
            ("watchhistory", watchhistory_default()),
            ("library", library_default()),
        ] {
            assert_eq!(binding(&map, 'p', 2), P_START, "{page}");
            assert_eq!(binding(&map, 'a', 2), A_START, "{page}");
        }
    }

    #[test]
    fn feed_uses_the_video_envs() {
        let map = feed_default();
        assert_eq!(
            binding(&map, 'p', 2),
            "parrun youtube-tui syncplay '${hover-video-url}' ${hover-video-start}"
        );
        assert_eq!(
            binding(&map, 'a', 2),
            "parrun ${terminal-emulator} youtube-tui syncplay '${hover-video-url}' ${hover-video-start} -- --no-video"
        );
    }

    #[test]
    fn pages_without_a_start_env_do_not_reference_one() {
        // these pages only set `hover-url`, an unset `${hover-start}` would reach syncplay verbatim
        for (page, map) in [
            ("playlist", playlist_default()),
            ("channel videos", channel_videos_default()),
            ("channel playlists", channel_playlists_default()),
        ] {
            assert_eq!(
                binding(&map, 'p', 2),
                "parrun youtube-tui syncplay '${hover-url}'",
                "{page}"
            );
            assert_eq!(
                binding(&map, 'a', 2),
                "parrun ${terminal-emulator} youtube-tui syncplay '${hover-url}' -- --no-video",
                "{page}"
            );
        }
    }

    #[test]
    fn looping_and_shuffle_bindings_still_use_plain_mpv() {
        for (page, map) in [
            ("search", search_default()),
            ("popular", popular_default()),
            ("trending", trending_default()),
            ("watchhistory", watchhistory_default()),
            ("library", library_default()),
            ("playlist", playlist_default()),
            ("channel videos", channel_videos_default()),
            ("channel playlists", channel_playlists_default()),
        ] {
            assert_eq!(
                binding(&map, 'A', 1),
                "parrun ${terminal-emulator} mpv '${hover-url}' --no-video --loop-playlist=inf --shuffle",
                "{page}"
            );
        }
        let feed = feed_default();
        let looping = "parrun ${terminal-emulator} mpv '${hover-channel-url}/videos' --no-video --loop-playlist=inf --shuffle";
        assert_eq!(binding(&feed, 'A', 1), looping);
        assert_eq!(binding(&feed, 'P', 1), looping);
    }

    /// The command goes through the same steps as in `run_command`: envs are substituted,
    /// the text is split on whitespace and joined again, then the shell tokenises it.
    fn tokens_after_expansion(command: &str, envs: &[(&str, &str)]) -> Vec<String> {
        let mut command = command.to_string();
        for (name, value) in envs {
            command = command.replace(&format!("${{{name}}}"), value);
        }
        let command = command.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        let args = command.strip_prefix("parrun ").expect("a parrun command");
        let out = Command::new("sh")
            .args(["-c", &format!("printf '%s\\n' {args}")])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }

    #[test]
    fn default_commands_expand_into_the_expected_arguments() {
        let envs = [
            ("hover-url", "https://youtube.com/watch?v=dQw4w9WgXcQ&t=1"),
            ("hover-start", "295"),
            ("terminal-emulator", "xterm -e"),
        ];
        assert_eq!(
            tokens_after_expansion(P_START, &envs),
            [
                "youtube-tui",
                "syncplay",
                "https://youtube.com/watch?v=dQw4w9WgXcQ&t=1",
                "295"
            ]
        );
        assert_eq!(
            tokens_after_expansion(A_START, &envs),
            [
                "xterm",
                "-e",
                "youtube-tui",
                "syncplay",
                "https://youtube.com/watch?v=dQw4w9WgXcQ&t=1",
                "295",
                "--",
                "--no-video"
            ]
        );
        let feed = feed_default();
        assert_eq!(
            tokens_after_expansion(
                binding(&feed, 'p', 2),
                &[
                    ("hover-video-url", "https://youtube.com/watch?v=dQw4w9WgXcQ"),
                    ("hover-video-start", "0"),
                ]
            ),
            [
                "youtube-tui",
                "syncplay",
                "https://youtube.com/watch?v=dQw4w9WgXcQ",
                "0"
            ]
        );
    }
}
