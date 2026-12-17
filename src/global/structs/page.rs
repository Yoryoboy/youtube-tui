use std::fmt::Debug;

use crate::config::*;
use crate::global::structs::AccountList;
use tui_additions::framework::Framework;
use typemap::Key;

// Page can be converted into PageConfig, which can then be converted into State
/// Covers all possible pages and variants
#[derive(Clone, PartialEq, Eq)]
pub enum Page {
    MainMenu(MainMenuPage),
    // Option<new channel selected index>
    Feed,
    Search(Search),
    SingleItem(SingleItemPage),
    ChannelDisplay(ChannelDisplayPage),
}

impl Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!(
            "{}(_)",
            match self {
                Self::MainMenu(_) => "MainMenu",
                Self::Feed => "Feed",
                Self::Search(_) => "Search",
                Self::SingleItem(_) => "SingleItem",
                Self::ChannelDisplay(_) => "ChannelDisplay",
            }
        ))
    }
}

impl Page {
    pub fn channeldisplay(&self) -> &ChannelDisplayPage {
        if let Self::ChannelDisplay(channeldisplaypage) = self {
            channeldisplaypage
        } else {
            panic!("not a channel display");
        }
    }
}

impl Default for Page {
    fn default() -> Self {
        Self::MainMenu(MainMenuPage::default())
    }
}

impl Key for Page {
    type Value = Self;
}

/// page variants for the main menu
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum MainMenuPage {
    #[default]
    Trending,
    Popular,
    History,
    Library,
    /// subscription feed of the logged in YouTube account
    YtFeed,
    /// watch history of the logged in YouTube account
    YtHistory,
    /// channels the logged in YouTube account is subscribed to
    YtSubs,
    /// Watch Later playlist of the logged in YouTube account
    WatchLater,
}

impl MainMenuPage {
    /// the YouTube account list displayed by this page, if any
    pub fn account_list(&self) -> Option<AccountList> {
        match self {
            Self::YtFeed => Some(AccountList::Feed),
            Self::YtHistory => Some(AccountList::History),
            Self::YtSubs => Some(AccountList::Subscriptions),
            Self::WatchLater => Some(AccountList::WatchLater),
            Self::Trending | Self::Popular | Self::History | Self::Library => None,
        }
    }
}

/// variants of the coannel display page
#[derive(Clone, PartialEq, Eq)]
pub struct ChannelDisplayPage {
    pub id: String,
    pub r#type: ChannelDisplayPageType,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChannelDisplayPageType {
    Main,
    Videos,
    Playlists,
}

/// Different items to be displayed on a single item page
#[derive(Clone, PartialEq, Eq)]
pub enum SingleItemPage {
    Video(String),
    Playlist(String),
}

impl Page {
    pub fn to_page_config(&self, framework: &Framework) -> PageConfig {
        let pages_config = framework.data.global.get::<PagesConfig>().unwrap();
        match self {
            Self::MainMenu(_) => pages_config.main_menu.clone(),
            Self::Feed => pages_config.feed.clone(),
            Self::Search(_) => pages_config.search.clone(),
            Self::SingleItem(_) => pages_config.singleitem.clone(),
            Self::ChannelDisplay(_) => pages_config.channeldisplay.clone(),
        }
    }

    // each page displays a text when loading, and that text is taken from config
    pub fn load_msg(&self, framework: &Framework) -> String {
        let pages_config = framework.data.global.get::<PagesConfig>().unwrap();
        match self {
            Self::MainMenu(_) => pages_config.main_menu.message.clone(),
            Self::Feed => pages_config.feed.message.clone(),
            Self::Search(_) => pages_config.search.message.clone(),
            Self::SingleItem(_) => pages_config.singleitem.message.clone(),
            Self::ChannelDisplay(_) => pages_config.channeldisplay.message.clone(),
        }
    }
}
