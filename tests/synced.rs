//! What the adapter answers a preset is held to is what Configarr 1.40.0 synced for it.
//!
//! `fixtures/configarr-1.40.0/synced` holds, for each TRaSH profile a preset names, the
//! custom formats a fresh Sonarr or Radarr held, the quality profile it held and the
//! report Configarr wrote, after Configarr 1.40.0 synced that profile into it from the
//! guides at the commit each names; `fixtures/configarr-1.40.0/guides` holds those guides
//! as Configarr's clone held them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use configarr_adapter::configarr::guidance::guidance;
use configarr_adapter::configarr::{Configarr, CONFIGURATION, REPORT};
use lemonfiber_ports::media::preset::Preset;
use lemonfiber_ports::media::Kind;
use lemonfiber_ports::service::{Catalogued, Profiled, Syncing as _};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

/// The quality profile a curator held after the sync.
#[derive(Debug, serde::Deserialize)]
struct Profile {
    name: String,
    #[serde(rename = "minFormatScore")]
    minimum: i32,
    #[serde(rename = "cutoffFormatScore")]
    cutoff: i32,
    #[serde(rename = "formatItems")]
    scores: BTreeMap<String, i32>,
}

/// What a curator held after Configarr synced one profile into it, and the report the
/// run wrote.
#[derive(Debug, serde::Deserialize)]
struct Synced {
    custom_formats: Vec<String>,
    profile: Profile,
    report: serde_json::Value,
}

/// A configuration directory of its own, removed when dropped.
struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copied(from: &Path, to: &Path) {
    let _ = std::fs::create_dir_all(to);
    for entry in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            copied(&path, &to.join(entry.file_name()));
        } else {
            let _ = std::fs::copy(&path, to.join(entry.file_name()));
        }
    }
}

fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// Configarr's configuration directory as the plugin ships it, with the recorded guides
/// in its clone.
fn configuration() -> Directory {
    let directory =
        Directory(std::env::temp_dir().join(format!("configarr-synced-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&directory.0);
    copied(&repository("config/configarr"), &directory.0);
    copied(
        &repository("fixtures/configarr-1.40.0/guides"),
        &directory.0.join("repos/trash-guides"),
    );
    directory
}

#[tokio::test]
async fn every_preset_is_answered_as_configarr_synced_its_profile() {
    let directory = configuration();
    assert!(directory.0.join(CONFIGURATION).is_file());
    let configarr = Configarr::at(&directory.0);

    for which in [Kind::Tv, Kind::Movies] {
        for preset in Preset::ALL {
            let profile = guidance(which, preset).profile();
            let recorded = std::fs::read(repository(&format!(
                "fixtures/configarr-1.40.0/synced/{profile}.json"
            )))
            .unwrap_or_default();
            let synced: Synced = serde_json::from_slice(&recorded)
                .unwrap_or_else(|why| unreachable!("{profile} was recorded: {why}"));
            let _ = std::fs::write(directory.0.join(REPORT), synced.report.to_string());
            let generated = synced
                .report
                .get("generatedAt")
                .and_then(serde_json::Value::as_str)
                .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
                .map(OffsetDateTime::unix_timestamp);
            let asked = Profiled {
                which,
                host: "curator".to_owned(),
                port: 8989,
                api_key: "0123456789abcdef0123456789abcdef".to_owned(),
                preset,
            };

            let answered = configarr.intended(&asked).await;

            let Ok(Catalogued::Read { intended }) = answered else {
                unreachable!("{profile}: {answered:?}");
            };
            assert_eq!(intended.formats, synced.custom_formats, "{profile}");
            assert!(generated.is_some(), "{profile}");
            assert_eq!(intended.ran, generated, "{profile}");
            let [held] = intended.profiles.as_slice() else {
                unreachable!("{profile}: {:?}", intended.profiles);
            };
            assert_eq!(
                (&held.name, held.minimum, held.cutoff),
                (
                    &synced.profile.name,
                    synced.profile.minimum,
                    synced.profile.cutoff
                ),
                "{profile}"
            );
            let answered: BTreeMap<String, i32> = held
                .scores
                .iter()
                .map(|scored| (scored.format.clone(), scored.score))
                .collect();
            for (format, score) in &answered {
                assert_eq!(
                    synced.profile.scores.get(format),
                    Some(score),
                    "{profile}: {format}"
                );
            }
            for (format, score) in synced
                .profile
                .scores
                .iter()
                .filter(|(_, score)| **score != 0)
            {
                assert_eq!(answered.get(format), Some(score), "{profile}: {format}");
            }
        }
    }
}
