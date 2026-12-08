use std::{fs, path::Path};

use delivery::{DeliveryConfig, Meeting, post_notes};
use serde_json::json;
use serenity::{
    http::Http,
    model::{
        channel::ChannelType,
        id::{ChannelId, GuildId},
    },
};

#[tokio::test]
#[ignore = "posts to the voice e2e Discord server"]
async fn posts_notes_in_a_public_thread() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.env.e2e");
    let settings = fs::read_to_string(path).expect("could not read .env.e2e");
    let setting = |key| {
        settings
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(name, value)| {
                (name.trim() == key).then(|| {
                    value
                        .split('#')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .trim_matches(['\'', '"'])
                })
            })
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| panic!("missing {key} in .env.e2e"))
    };
    let guild_id = setting("E2E_GUILD_ID")
        .parse::<GuildId>()
        .expect("invalid E2E_GUILD_ID");
    let text_id = setting("E2E_TEXT_CHANNEL_ID")
        .parse::<ChannelId>()
        .expect("invalid E2E_TEXT_CHANNEL_ID");
    let http = Http::new(setting("E2E_RECORDER_TOKEN"));
    let channel = http
        .get_channel(text_id)
        .await
        .ok()
        .and_then(|channel| channel.guild())
        .filter(|channel| channel.guild_id == guild_id && channel.kind == ChannelType::Text)
        .expect("e2e notes channel is not a reachable text channel in the e2e guild");

    let meeting = Meeting {
        channel_id: text_id,
        channel_name: &channel.name,
        started_at: "2026-06-04T10:00:00Z",
    };
    let config = DeliveryConfig {
        notes_channel_id: Some(text_id),
        use_thread: true,
    };
    let notes = json!({"title": "Delivery e2e check", "tldr": "Synthetic note from the Rust delivery test."});
    let target = post_notes(&http, &meeting, &config, &notes, &[])
        .await
        .unwrap_or_else(|_| panic!("could not post the e2e note"));
    assert!(
        target != text_id,
        "thread creation fell back to the e2e notes channel"
    );

    let thread = http
        .get_channel(target)
        .await
        .ok()
        .and_then(|channel| channel.guild())
        .expect("could not fetch the e2e thread");
    assert!(
        thread.guild_id == guild_id && thread.parent_id == Some(text_id),
        "unexpected e2e thread location"
    );
    assert_eq!(thread.kind, ChannelType::PublicThread);
}
