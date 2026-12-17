//! Pages backed by the user's YouTube account (history, subscription feed, subscriptions, Watch
//! Later), authenticated with cookies read from a local Chrome profile.

use std::error::Error;

use crate::{config::AccountConfig, global::structs::Item};

/// Data that can be loaded from the logged in YouTube account
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AccountList {
    Feed,
    History,
    Subscriptions,
    WatchLater,
}

#[cfg(feature = "account")]
mod imp {
    use std::{error::Error, sync::Mutex};

    use rustypipe::client::RustyPipe;

    use super::AccountList;
    use crate::{
        config::AccountConfig,
        global::{
            functions::chrome_cookies::load_chrome_youtube_cookie,
            structs::{channel_item_convert, video_item_convert, Item},
        },
        RUNTIME,
    };

    /// Logged in client, created on first use. It is built without storage or reporter so
    /// neither the login cookie nor account data is written to disk.
    static CLIENT: Mutex<Option<RustyPipe>> = Mutex::new(None);

    fn client(config: &AccountConfig) -> Result<RustyPipe, Box<dyn Error>> {
        let mut client = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = client.as_ref() {
            return Ok(client.clone());
        }

        if config.chrome_profile.trim().is_empty() {
            return Err(
                "No YouTube account set up: set `account.chrome_profile` in main.yml".into(),
            );
        }

        let cookie = load_chrome_youtube_cookie(Some(&config.chrome_dir), &config.chrome_profile)?;
        let new_client = RustyPipe::builder()
            .no_storage()
            // reports would write account responses to the working directory
            .no_reporter()
            .build()?;
        RUNTIME
            .get()
            .unwrap()
            .block_on(new_client.user_auth_set_cookie(cookie))
            .map_err(|e| format!("YouTube rejected the Chrome login cookies: {e}"))?;

        *client = Some(new_client.clone());
        Ok(new_client)
    }

    pub fn load(
        list: AccountList,
        config: &AccountConfig,
        image_index: usize,
    ) -> Result<Vec<Item>, Box<dyn Error>> {
        let result = load_with_client(list, config, image_index);
        if result.is_err() {
            // cookies may have expired or the config changed, read them again next time
            *CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        result
    }

    fn load_with_client(
        list: AccountList,
        config: &AccountConfig,
        image_index: usize,
    ) -> Result<Vec<Item>, Box<dyn Error>> {
        let query = client(config)?.query();
        let runtime = RUNTIME.get().unwrap();
        let video = |video| Item::from_common_video(video_item_convert(video), image_index);

        Ok(match list {
            AccountList::Feed => runtime
                .block_on(query.subscription_feed())?
                .items
                .into_iter()
                .map(video)
                .collect(),
            AccountList::History => runtime
                .block_on(query.history())?
                .items
                .into_iter()
                .map(|entry| video(entry.item))
                .collect(),
            AccountList::Subscriptions => runtime
                .block_on(query.subscriptions())?
                .items
                .into_iter()
                .map(|channel| {
                    Item::from_common_channel(channel_item_convert(channel), image_index)
                })
                .collect(),
            AccountList::WatchLater => runtime
                .block_on(query.watch_later())?
                .videos
                .items
                .into_iter()
                .map(video)
                .collect(),
        })
    }
}

/// Load one of the account lists as displayable items
pub fn load_account_list(
    list: AccountList,
    config: &AccountConfig,
    image_index: usize,
) -> Result<Vec<Item>, Box<dyn Error>> {
    #[cfg(feature = "account")]
    {
        imp::load(list, config, image_index)
    }
    #[cfg(not(feature = "account"))]
    {
        let _ = (list, config, image_index);
        Err("youtube-tui was built without the `account` feature".into())
    }
}
