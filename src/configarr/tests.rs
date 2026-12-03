use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use lemonfiber_adapter_kit::shared::Shared;
use lemonfiber_ports::media::preset::Preset;
use lemonfiber_ports::media::Kind;
use lemonfiber_ports::service::{Applied, Catalogued, Failure, Profiled, Syncing as _};

use super::catalogue::GuideFormat;
use super::guidance::{guidance, holds};
use super::{Configarr, Unread, CONFIGURATION, LARGEST_EDIT, PRESETS, REPORT, SECRETS, SHIPPED};

const KEY: &str = "curatorkey";

/// A configuration directory of its own, removed when dropped.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("configarr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let _ = std::fs::create_dir_all(&path);
        Self(path)
    }

    fn holding(name: &str, configuration: &str) -> Self {
        let directory = Self::new(name);
        let _ = std::fs::write(directory.0.join(CONFIGURATION), configuration);
        directory
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn profiled(which: Kind, preset: Preset) -> Profiled {
    Profiled {
        which,
        host: "radarr".to_owned(),
        port: 7878,
        api_key: KEY.to_owned(),
        preset,
    }
}

#[tokio::test]
async fn a_preset_applied_is_written_with_its_key_owner_only_and_reads_back() {
    let directory = Directory::holding("apply", SHIPPED);
    let configarr = Configarr::at(&directory.0);

    assert!(matches!(
        configarr
            .apply(&profiled(Kind::Movies, Preset::Maximum))
            .await,
        Ok(Applied::OnRestart)
    ));

    let written = directory.file(CONFIGURATION);
    let maximum = guidance(Kind::Movies, Preset::Maximum);
    assert!(written.starts_with("# lemonfiber wrote this; sha256 "));
    assert!(written.contains(&format!("- template: {}", maximum.profile())));
    assert!(written.contains(&format!("type: {}", maximum.sizes())));
    assert!(written.contains("base_url: http://radarr:7878"));
    assert!(written.contains("api_key: !secret radarr_api_key"));
    assert!(!written.contains(KEY));
    assert_eq!(
        directory.file(SECRETS),
        format!("radarr_api_key: \"{KEY}\"\n")
    );
    let mode = std::fs::metadata(directory.0.join(SECRETS))
        .map(|held| held.permissions().mode() & 0o777)
        .unwrap_or_default();
    assert_eq!(mode, 0o600);
    assert_eq!(
        configarr.applied(Kind::Movies).await.ok(),
        Some(Some(Preset::Maximum))
    );
    assert_eq!(configarr.applied(Kind::Tv).await.ok(), Some(None));
}

#[tokio::test]
async fn each_curator_keeps_its_own_key_and_preset_and_an_operators_secret_stays() {
    let directory = Directory::new("both");
    let _ = std::fs::write(
        directory.0.join(SECRETS),
        "sonarr_api_key: \"old\"\nmine: \"kept\"\n",
    );
    let configarr = Configarr::at(&directory.0);

    assert!(configarr
        .apply(&profiled(Kind::Tv, Preset::HighQuality))
        .await
        .is_ok());
    assert!(configarr
        .apply(&profiled(Kind::Movies, Preset::SpaceSaving))
        .await
        .is_ok());

    let secrets = directory.file(SECRETS);
    assert!(secrets.contains("mine: \"kept\""));
    assert!(secrets.contains(&format!("sonarr_api_key: \"{KEY}\"")));
    assert!(secrets.contains(&format!("radarr_api_key: \"{KEY}\"")));
    assert!(!secrets.contains("old"));
    assert_eq!(
        configarr.applied(Kind::Tv).await.ok(),
        Some(Some(Preset::HighQuality))
    );
    assert_eq!(
        configarr.applied(Kind::Movies).await.ok(),
        Some(Some(Preset::SpaceSaving))
    );
}

#[tokio::test]
async fn a_section_no_curator_was_pointed_at_stays_disabled_and_keyless() {
    let directory = Directory::holding("keyless", SHIPPED);
    let configarr = Configarr::at(&directory.0);

    assert!(configarr
        .apply(&profiled(Kind::Tv, Preset::Balanced))
        .await
        .is_ok());

    let written = directory.file(CONFIGURATION);
    let (sonarr, radarr) = written.split_once("\nradarr:").unwrap_or_default();
    assert!(sonarr.contains("    enabled: true\n"));
    assert!(radarr.contains("    enabled: false\n"));
    assert!(!radarr.contains("enabled: true"));
    assert!(!directory.file(SECRETS).contains("radarr_api_key"));
}

#[tokio::test]
async fn a_configuration_changed_by_hand_is_named_and_never_written_over() {
    let directory = Directory::holding("edited", SHIPPED);
    let configarr = Configarr::at(&directory.0);
    assert!(configarr
        .apply(&profiled(Kind::Tv, Preset::Balanced))
        .await
        .is_ok());
    let edited = directory
        .file(CONFIGURATION)
        .replace("type: series", "type: anime");
    let _ = std::fs::write(directory.0.join(CONFIGURATION), &edited);

    for answer in [
        configarr.apply(&profiled(Kind::Tv, Preset::Maximum)).await,
        configarr.applied(Kind::Tv).await.map(|_| Applied::Now),
    ] {
        assert!(
            matches!(&answer, Err(Failure::Refused { detail, .. }) if detail.contains(CONFIGURATION)),
            "{answer:?}"
        );
    }
    assert_eq!(directory.file(CONFIGURATION), edited);
}

#[tokio::test]
async fn a_preset_record_changed_by_hand_is_customised() {
    let directory = Directory::holding("record", SHIPPED);
    let configarr = Configarr::at(&directory.0);
    assert!(configarr
        .apply(&profiled(Kind::Tv, Preset::Balanced))
        .await
        .is_ok());

    let _ = std::fs::write(directory.0.join(PRESETS), r#"{"tv":"maximum"}"#);
    let moved = configarr.applied(Kind::Tv).await;
    let _ = std::fs::write(directory.0.join(PRESETS), "not json");
    let broken = configarr.applied(Kind::Tv).await;

    for answer in [moved, broken] {
        assert!(matches!(answer, Err(Failure::Refused { .. })), "{answer:?}");
    }
}

#[tokio::test]
async fn an_address_or_key_out_of_its_grammar_is_refused_before_anything_is_written() {
    let directory = Directory::holding("grammar", SHIPPED);
    let configarr = Configarr::at(&directory.0);

    for (host, port, key) in [
        ("radarr\n", 7878, KEY),
        ("", 7878, KEY),
        ("radarr", 0, KEY),
        ("a/b", 7878, KEY),
        ("radarr", 7878, "a\"b"),
        ("radarr", 7878, ""),
    ] {
        let mut asked = profiled(Kind::Movies, Preset::Balanced);
        host.clone_into(&mut asked.host);
        asked.port = port;
        key.clone_into(&mut asked.api_key);
        assert!(matches!(
            configarr.apply(&asked).await,
            Err(Failure::Refused { .. })
        ));
    }
    assert_eq!(directory.file(CONFIGURATION), SHIPPED);
    assert!(directory.file(SECRETS).is_empty());
}

#[tokio::test]
async fn a_link_or_a_file_that_is_not_text_is_refused_naming_it() {
    let linked = Directory::new("linked");
    let outside = Directory::holding("linked-outside", SHIPPED);
    let _ = std::os::unix::fs::symlink(outside.0.join(CONFIGURATION), linked.0.join(CONFIGURATION));
    let binary = Directory::new("binary");
    let _ = std::fs::write(binary.0.join(CONFIGURATION), [0xff, 0xfe]);

    for at in [&linked, &binary] {
        let refused = Configarr::at(&at.0)
            .apply(&profiled(Kind::Tv, Preset::Balanced))
            .await;
        assert!(
            matches!(&refused, Err(Failure::Refused { detail, .. }) if detail.contains(CONFIGURATION)),
            "{refused:?}"
        );
    }
    assert_eq!(outside.file(CONFIGURATION), SHIPPED);
}

#[tokio::test]
async fn a_directory_that_is_not_there_is_unavailable() {
    let configarr = Configarr::at(Path::new("/nonexistent/configarr-configuration"));

    assert!(!configarr.answers().await);
    assert!(matches!(
        configarr.apply(&profiled(Kind::Tv, Preset::Balanced)).await,
        Err(Failure::Unavailable { .. })
    ));
}

#[tokio::test]
async fn a_configuration_that_is_the_adapters_own_has_no_edit_and_reapply_is_apply() {
    let directory = Directory::holding("own", SHIPPED);
    let configarr = Configarr::at(&directory.0);

    assert!(matches!(
        configarr.edited(&profiled(Kind::Tv, Preset::Maximum)).await,
        Ok(None)
    ));
    let reapplied = configarr
        .reapply(&profiled(Kind::Tv, Preset::Maximum))
        .await;

    assert!(
        matches!(&reapplied, Ok(done) if done.replaced.is_none() && done.applied == Applied::OnRestart),
        "{reapplied:?}"
    );
    assert_eq!(
        configarr.applied(Kind::Tv).await.ok(),
        Some(Some(Preset::Maximum))
    );
}

#[tokio::test]
async fn a_hand_edit_is_answered_whole_beside_what_putting_the_profiles_back_writes() {
    let directory = Directory::holding("handed", SHIPPED);
    let configarr = Configarr::at(&directory.0);
    assert!(configarr
        .apply(&profiled(Kind::Movies, Preset::Maximum))
        .await
        .is_ok());
    let edited = "sonarr:\n  mine:\n    base_url: http://elsewhere:1\n";
    let _ = std::fs::write(directory.0.join(CONFIGURATION), edited);

    let answer = configarr
        .edited(&profiled(Kind::Tv, Preset::Balanced))
        .await;

    let Ok(Some(edit)) = answer else {
        unreachable!("a hand edit is answered: {answer:?}");
    };
    assert_eq!(edit.path, CONFIGURATION);
    assert_eq!(edit.on_disk, edited);
    assert!(edit.preset.starts_with("# lemonfiber wrote this; sha256 "));
    assert!(holds(&edit.preset, Kind::Tv, Preset::Balanced));
    assert!(holds(&edit.preset, Kind::Movies, Preset::Maximum));
    assert!(!edit.preset.contains(KEY));
    assert_eq!(directory.file(CONFIGURATION), edited);
}

#[tokio::test]
async fn reapply_writes_over_a_hand_edit_and_answers_what_it_replaced() {
    let directory = Directory::holding("reapply", "sonarr:\n  mine: {}\n");
    let _ = std::fs::write(directory.0.join(PRESETS), "not json");
    let configarr = Configarr::at(&directory.0);

    let answer = configarr
        .reapply(&profiled(Kind::Tv, Preset::Maximum))
        .await;

    let Ok(done) = answer else {
        unreachable!("reapply writes: {answer:?}");
    };
    assert_eq!(done.applied, Applied::OnRestart);
    assert_eq!(
        done.replaced.map(|edit| (edit.on_disk, edit.preset)),
        Some((
            "sonarr:\n  mine: {}\n".to_owned(),
            directory.file(CONFIGURATION)
        ))
    );
    assert_eq!(
        configarr.applied(Kind::Tv).await.ok(),
        Some(Some(Preset::Maximum))
    );
    assert!(directory.file(SECRETS).contains(KEY));
}

#[tokio::test]
async fn an_edit_larger_than_an_edit_carries_is_refused_and_left() {
    let large = format!("# {}\n", "a".repeat(LARGEST_EDIT));
    let directory = Directory::holding("large", &large);
    let configarr = Configarr::at(&directory.0);

    for answer in [
        configarr
            .edited(&profiled(Kind::Tv, Preset::Balanced))
            .await
            .map(|_| ()),
        configarr
            .reapply(&profiled(Kind::Tv, Preset::Balanced))
            .await
            .map(|_| ()),
    ] {
        assert!(
            matches!(&answer, Err(Failure::Refused { detail, .. }) if detail.contains("larger than")),
            "{answer:?}"
        );
    }
    assert_eq!(directory.file(CONFIGURATION), large);
}

#[tokio::test]
async fn an_edit_asked_with_a_curator_out_of_grammar_is_refused() {
    let directory = Directory::holding("edit-grammar", SHIPPED);
    let mut asked = profiled(Kind::Tv, Preset::Balanced);
    asked.port = 0;

    assert!(matches!(
        Configarr::at(&directory.0).edited(&asked).await,
        Err(Failure::Refused { .. })
    ));
}

#[test]
fn every_secret_the_shipped_configuration_names_is_shipped_blank() {
    let secrets = include_str!("../../config/configarr/secrets.yml");
    let named: Vec<&str> = SHIPPED
        .lines()
        .filter_map(|line| line.split_once("!secret ").map(|(_, name)| name.trim()))
        .collect();

    assert_eq!(named, ["sonarr_api_key", "radarr_api_key"]);
    for name in named {
        assert!(
            secrets.lines().any(|line| line == format!("{name}: \"\"")),
            "{name}"
        );
    }
}

/// Where the guides for series sit beneath a configuration directory.
const SERIES_GUIDES: &str = "repos/trash-guides/docs/json/sonarr";

/// When the reports below were generated, in whole Unix seconds.
const GENERATED: i64 = 1_796_231_316;

/// `directory` holding guides for series in which the Balanced profile names one format.
fn guides(directory: &Directory) {
    let root = directory.0.join(SERIES_GUIDES);
    for kind in ["quality-profiles", "cf", "cf-groups"] {
        let _ = std::fs::create_dir_all(root.join(kind));
    }
    let profile = guidance(Kind::Tv, Preset::Balanced).profile();
    let _ = std::fs::write(
        root.join("quality-profiles/web-1080p.json"),
        format!(
            r#"{{"trash_id": "{profile}", "name": "WEB-1080p", "minFormatScore": 0,
            "cutoffFormatScore": 10000, "formatItems": {{"AMZN": "amzn"}}}}"#
        ),
    );
    let _ = std::fs::write(
        root.join("cf/amzn.json"),
        r#"{"trash_id": "amzn", "name": "AMZN", "trash_scores": {"default": 70}}"#,
    );
    let _ = std::fs::write(root.join("cf/README.md"), "not a guide file");
}

/// A report of a run generated at [`GENERATED`] that synced `instances`.
fn report(dry_run: bool, instances: &str) -> String {
    format!(
        r#"{{"generatedAt": "2026-12-02T17:08:36.374Z", "dryRun": {dry_run}, "instances": [{instances}]}}"#
    )
}

#[tokio::test]
async fn a_preset_is_answered_from_the_guides_and_the_report_of_the_last_run() {
    let directory = Directory::holding("intended", SHIPPED);
    guides(&directory);
    let configarr = Configarr::at(&directory.0);
    let asked = profiled(Kind::Tv, Preset::Balanced);
    let ran = |answered: Result<Catalogued, Failure>| match answered {
        Ok(Catalogued::Read { intended }) => {
            assert_eq!(intended.formats, ["AMZN"]);
            intended.ran
        }
        other => unreachable!("{other:?}"),
    };

    assert_eq!(ran(configarr.intended(&asked).await), None);
    for (dry_run, instances, expected) in [
        (
            false,
            r#"{"arrType": "SONARR", "instanceName": "series", "entries": []}"#,
            Some(GENERATED),
        ),
        (
            true,
            r#"{"arrType": "SONARR", "instanceName": "series", "entries": []}"#,
            None,
        ),
        (
            false,
            r#"{"arrType": "RADARR", "instanceName": "series", "entries": []}"#,
            None,
        ),
        (
            false,
            r#"{"arrType": "SONARR", "instanceName": "anime", "entries": []}"#,
            None,
        ),
        (false, "", None),
    ] {
        let _ = std::fs::write(directory.0.join(REPORT), report(dry_run, instances));
        assert_eq!(
            ran(configarr.intended(&asked).await),
            expected,
            "{instances}"
        );
    }
}

#[tokio::test]
async fn a_report_configarr_did_not_write_is_refused_naming_it() {
    let directory = Directory::holding("intended-report", SHIPPED);
    guides(&directory);
    let configarr = Configarr::at(&directory.0);
    let asked = profiled(Kind::Tv, Preset::Balanced);

    for written in [
        "{".to_owned(),
        r#"{"generatedAt": "yesterday", "dryRun": false, "instances": [{"arrType": "SONARR", "instanceName": "series"}]}"#.to_owned(),
    ] {
        let _ = std::fs::write(directory.0.join(REPORT), written);
        assert!(matches!(
            configarr.intended(&asked).await,
            Err(Failure::Refused { detail, .. }) if detail == format!("{REPORT} is not a report Configarr writes")
        ));
    }
}

#[tokio::test]
async fn guides_not_cloned_or_not_read_are_answered_unreadable_with_why() {
    let directory = Directory::holding("intended-guides", SHIPPED);
    let configarr = Configarr::at(&directory.0);
    let asked = profiled(Kind::Tv, Preset::Balanced);

    assert!(matches!(
        configarr.intended(&asked).await,
        Ok(Catalogued::Unreadable { .. })
    ));

    guides(&directory);
    let _ = std::fs::write(directory.0.join(SERIES_GUIDES).join("cf/broken.json"), "[");
    assert!(matches!(
        configarr.intended(&asked).await,
        Ok(Catalogued::Unreadable { why }) if why.starts_with("sonarr/cf/broken.json is not a guide file")
    ));

    let _ = std::fs::remove_file(directory.0.join(SERIES_GUIDES).join("cf/broken.json"));
    assert!(matches!(
        configarr.intended(&profiled(Kind::Tv, Preset::Maximum)).await,
        Ok(Catalogued::Unreadable { why }) if why.starts_with("the guides hold no quality profile")
    ));

    let _ = std::fs::write(
        directory.0.join(SERIES_GUIDES).join("cf/large.json"),
        vec![
            b' ';
            usize::try_from(lemonfiber_adapter_kit::shared::LARGEST).unwrap_or_default() + 1
        ],
    );
    assert!(matches!(
        configarr.intended(&asked).await,
        Ok(Catalogued::Unreadable { why }) if why.contains("large.json")
    ));

    let _ = std::fs::remove_file(directory.0.join(SERIES_GUIDES).join("cf/large.json"));
    let elsewhere = Directory::new("intended-guides-elsewhere");
    let _ = std::fs::rename(
        directory.0.join(SERIES_GUIDES).join("cf"),
        elsewhere.0.join("cf"),
    );
    let _ = std::os::unix::fs::symlink(
        elsewhere.0.join("cf"),
        directory.0.join(SERIES_GUIDES).join("cf"),
    );
    assert!(matches!(
        configarr.intended(&asked).await,
        Ok(Catalogued::Unreadable { why }) if why.contains("is a link or not a plain file")
    ));
}

#[tokio::test]
async fn guides_past_the_bound_are_not_held() {
    let directory = Directory::holding("intended-bound", SHIPPED);
    guides(&directory);
    let mut held = 0;

    let read: Result<Vec<GuideFormat>, Unread> = Configarr::guide_files(
        &Shared::at(&directory.0.join(SERIES_GUIDES)),
        "sonarr",
        "cf",
        &mut held,
        8,
    )
    .await;

    assert!(matches!(
        read,
        Err(why) if why.to_string() == "the guides are larger than the 8 bytes read"
    ));
}

#[tokio::test]
async fn a_configuration_changed_by_hand_answers_no_catalogue() {
    let directory = Directory::holding("intended-edited", "sonarr: {}\n");
    guides(&directory);

    assert!(matches!(
        Configarr::at(&directory.0)
            .intended(&profiled(Kind::Tv, Preset::Balanced))
            .await,
        Err(Failure::Refused { .. })
    ));
}
