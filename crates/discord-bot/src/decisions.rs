use std::collections::HashSet;

use setup::javascript::js_trim;
use store::config::GuildConfig;

pub(crate) fn auto_join_allowed(cfg: &GuildConfig, channel: &str) -> bool {
    cfg.auto_join.unwrap_or_default()
        && !cfg
            .auto_join_excluded_channels
            .iter()
            .any(|id| id == channel)
}

pub(crate) fn should_auto_join(human_count: usize, auto_join: bool, connected: bool) -> bool {
    auto_join && !connected && human_count > 1
}

pub(crate) fn should_auto_leave(human_count: usize, connected: bool) -> bool {
    connected && meeting_over(human_count)
}

pub(crate) fn meeting_over(human_count: usize) -> bool {
    human_count <= 1
}

pub(crate) fn parse_speaker_bot_ids(value: Option<&str>) -> HashSet<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(js_trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn counts_as_person(bot: bool, id: &str, speaker_bots: &HashSet<String>) -> bool {
    !bot || speaker_bots.contains(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_auto_join_true_when_more_than_one_human_and_auto_join_enabled_and_not_connected() {
        assert!(should_auto_join(2, true, false));
    }

    #[test]
    fn auto_join_skips_only_the_excluded_channels() {
        let mut cfg = GuildConfig {
            auto_join_excluded_channels: vec!["20".into()],
            ..GuildConfig::default()
        };
        assert!(!auto_join_allowed(&cfg, "20"));
        assert!(auto_join_allowed(&cfg, "21"));
        cfg.auto_join = Some(false);
        assert!(!auto_join_allowed(&cfg, "21"));
    }

    #[test]
    fn should_auto_join_false_when_auto_join_disabled() {
        assert!(!should_auto_join(5, false, false));
    }

    #[test]
    fn should_auto_join_false_when_already_connected() {
        assert!(!should_auto_join(5, true, true));
    }

    #[test]
    fn should_auto_join_false_when_at_most_one_human() {
        assert!(!should_auto_join(1, true, false));
    }

    #[test]
    fn should_auto_leave_true_when_connected_and_at_most_one_human() {
        assert!(should_auto_leave(1, true));
        assert!(!should_auto_leave(2, true));
        assert!(!should_auto_leave(0, false));
    }

    #[test]
    fn counts_as_person_humans_count_bots_do_not_unless_listed_as_e2e_speaker_bots() {
        let empty = parse_speaker_bot_ids(None);
        assert!(empty.is_empty());
        assert!(counts_as_person(false, "1", &empty));
        assert!(!counts_as_person(true, "2", &empty));
        let speakers = parse_speaker_bot_ids(Some(" 2, 9 "));
        assert!(counts_as_person(true, "2", &speakers));
        assert!(!counts_as_person(true, "3", &speakers));
    }
}
