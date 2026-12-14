mod common;

use common::baseline;
use guild_relay::{
    config::{BusyPolicy, Config, Mode, Trigger},
    message::{Author, Change, Field},
};

#[test]
fn configuration_round_trips_and_invalid_edits_preserve_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.toml");
    let mut config = Config::parse("version = 1").unwrap();
    assert_eq!(config.delivery.mode, Mode::Batch);
    assert_eq!(config.delivery.busy_policy, BusyPolicy::Merge);
    assert!(config.scope.ignore_self);
    assert!(!config.scope.include_private_threads);
    assert!(!config.lifecycle.auto_resume);
    config.save(&file).unwrap();
    config
        .filter
        .include_author_ids
        .push("15".to_owned().try_into().unwrap());
    config.save(&file).unwrap();
    let saved = Config::load(&file).unwrap();
    assert_eq!(config, saved);
    config.filter.include_keywords.push(" ".into());
    assert!(config.save(&file).is_err());
    assert_eq!(Config::load(&file).unwrap(), saved);
}

#[test]
fn invalid_configuration_never_silently_relaxes_a_filter() {
    for input in [
        "",
        "version=2",
        "version=1\n[filter]\ninclude_autor_ids=['8']",
        "version=1\n[filter]\nexclude_author_ids=['0']",
        "version=1\n[delivery]\ninterval_seconds=0",
        "version=1\n[scope]\ninclude_private_threads=true",
        "version=1\n[lifecycle]\nauto_resume=true",
        "version=1\ntoken='do-not-echo'",
    ] {
        let error = Config::parse(input).unwrap_err();
        assert!(!error.to_string().contains("do-not-echo"));
    }
}

#[test]
fn automatic_downloads_require_bounded_explicit_consent() {
    for options in [
        "",
        "automatic_types=['*/*']",
        "automatic_types=['text/plain']\nmax_bytes=0",
        "automatic_types=['text/plain']\nmax_bytes=4194305",
        "automatic_types=['image/png']\n[delivery]\nmode='on_demand'",
    ] {
        let config = format!("version=1\n[attachments]\nmode='automatic'\n{options}");
        assert!(Config::parse(&config).is_err());
    }
}

#[test]
fn bounded_patterns_and_message_type_filters_reject_ambiguous_input() {
    let excessive = serde_json::json!({"version":1,"filter":{"include_patterns":["["]},"rules":[{
        "event":"message.create","mode":"batch","busy_policy":"merge",
        "filter":{"exclude_patterns":vec!["note";16]}}]});
    let parsed: Config = serde_json::from_value(excessive).unwrap();
    assert!(
        parsed
            .validate()
            .unwrap_err()
            .to_string()
            .contains("at most 16")
    );
    for pattern in ["", "(?=no)", "(a)\\1", "[", "a{5000000}", &"x".repeat(257)] {
        assert!(
            Config::parse(&format!(
                "version=1\n[filter]\ninclude_patterns=['{pattern}']"
            ))
            .is_err()
        );
    }
    let config=Config::parse("version=1\n[filter]\ninclude_patterns=['(?i)^deploy']\nexclude_patterns=['draft$']\ninclude_message_types=[0,19]\nexclude_message_types=[19]").unwrap();
    let Change::Create(mut message) = baseline().change else {
        unreachable!()
    };
    assert!(!config.filter.matches(&message));
    message.message_type = Some(0);
    assert!(config.filter.matches(&message));
    message.message_type = Some(19);
    assert!(!config.filter.matches(&message));
    message.message_type = Some(0);
    message.content.push_str(" draft");
    assert!(!config.filter.matches(&message));
    assert_eq!(
        Config::parse(&toml::to_string(&config).unwrap()).unwrap(),
        config
    );
}

#[test]
fn filters_combine_categories_and_exclusions_win() {
    let Change::Create(mut message) = baseline().change else {
        unreachable!()
    };
    let config = Config::parse(
        r#"
version = 1
[filter]
include_author_ids = ["15","34"]
include_sources = ["user","webhook"]
include_keywords = ["delayed","ready"]
exclude_keywords = ["draft"]
"#,
    )
    .unwrap();
    assert!(config.filter.matches(&message));
    message.content = "ready draft".into();
    assert!(!config.filter.matches(&message));
    message.content = "ready".into();
    let id = "15".to_owned().try_into().unwrap();
    message.author = Author::Bot { id };
    assert!(!config.filter.matches(&message));
    message.author = Author::Webhook { webhook_id: id };
    assert!(config.filter.matches(&message));
    message.author = Author::User {
        id: "100".to_owned().try_into().unwrap(),
    };
    assert!(!config.filter.matches(&message));
}

#[test]
fn rules_use_the_first_match_and_respect_on_demand_mode() {
    let Change::Create(message) = baseline().change else {
        unreachable!()
    };
    let mut config = Config::parse(
        r#"
version = 1
[[rules]]
event = "message.update"
changed_fields_any = ["content"]
mode = "immediate"
busy_policy = "queue"
[rules.filter]
include_keywords = ["delayed"]
[[rules]]
event = "message.update"
mode = "batch"
busy_policy = "merge"
"#,
    )
    .unwrap();
    assert_eq!(
        config.strategy(&message, Trigger::Update, &[Field::Content]),
        (Mode::Immediate, BusyPolicy::Queue)
    );
    assert_eq!(
        config.strategy(&message, Trigger::Update, &[Field::Embeds]),
        (Mode::Batch, BusyPolicy::Merge)
    );
    config.delivery.mode = Mode::OnDemand;
    assert_eq!(
        config
            .strategy(&message, Trigger::Update, &[Field::Content])
            .0,
        Mode::OnDemand
    );
}
