//! What the guides give a TRaSH quality profile, resolved as Configarr resolves an
//! included `TRASH` template.
//!
//! The custom formats a profile is held to are those its guide profile's `formatItems`
//! name and those of every group that is on by default and whose `quality_profiles`
//! `include` names the profile by its name: each such group's required formats and the
//! ones it selects by default. A format's score is the one its `trash_scores` give the
//! profile's `trash_score_set`, else its `default`, and one with neither is synced
//! unscored. A profile's minimum and cutoff are its guide profile's. Every `trash_id` is
//! matched exactly, and one the guides do not hold is refused rather than passed over, as
//! Configarr refuses it when it enforces its configuration.

use std::collections::{BTreeMap, BTreeSet};

use lemonfiber_ports::service::{FormatScore, Intended, IntendedProfile};
use serde::Deserialize;

/// The score set every guide custom format may give a score for.
const DEFAULT_SCORES: &str = "default";

/// A flag the guides write as a boolean or as the text `true`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Flag {
    /// Written as a boolean.
    Boolean(bool),
    /// Written as text.
    Text(String),
}

impl Flag {
    /// Whether the flag is on, as Configarr reads it: `true` or exactly the text `true`.
    fn on(flag: Option<&Self>) -> bool {
        match flag {
            Some(Self::Boolean(on)) => *on,
            Some(Self::Text(text)) => text == "true",
            None => false,
        }
    }
}

/// A guide quality profile.
#[derive(Debug, Clone, Deserialize)]
pub struct GuideProfile {
    trash_id: String,
    name: String,
    #[serde(rename = "minFormatScore")]
    minimum: i32,
    #[serde(rename = "cutoffFormatScore")]
    cutoff: i32,
    #[serde(default)]
    trash_score_set: Option<String>,
    #[serde(rename = "formatItems", default)]
    format_items: BTreeMap<String, String>,
}

/// A guide custom format.
#[derive(Debug, Clone, Deserialize)]
pub struct GuideFormat {
    trash_id: String,
    name: String,
    #[serde(default)]
    trash_scores: BTreeMap<String, i32>,
}

/// One custom format a guide group holds.
#[derive(Debug, Clone, Deserialize)]
struct Member {
    trash_id: String,
    required: bool,
    #[serde(default)]
    default: Option<Flag>,
}

/// The quality profiles a guide group is for, by name.
#[derive(Debug, Clone, Default, Deserialize)]
struct Profiles {
    #[serde(default)]
    include: BTreeMap<String, String>,
}

/// A guide custom format group.
#[derive(Debug, Clone, Deserialize)]
pub struct GuideGroup {
    #[serde(default)]
    default: Option<Flag>,
    #[serde(default)]
    custom_formats: Vec<Member>,
    #[serde(default)]
    quality_profiles: Profiles,
}

impl GuideGroup {
    /// The `trash_id` of each format the group gives the profile named `profile`: none
    /// where it is not on by default or does not include that profile, and otherwise its
    /// required formats and those it selects by default.
    fn given(&self, profile: &str) -> impl Iterator<Item = &str> {
        let gives =
            Flag::on(self.default.as_ref()) && self.quality_profiles.include.contains_key(profile);
        self.custom_formats
            .iter()
            .filter(move |member| gives && (member.required || Flag::on(member.default.as_ref())))
            .map(|member| member.trash_id.as_str())
    }
}

/// The guides for one curator: its quality profiles, custom formats and groups.
#[derive(Debug, Clone, Default)]
pub struct Guide {
    /// Each quality profile.
    pub profiles: Vec<GuideProfile>,
    /// Each custom format.
    pub formats: Vec<GuideFormat>,
    /// Each custom format group.
    pub groups: Vec<GuideGroup>,
}

/// What the guides give the TRaSH quality profile `trash_id`: each format by name and the
/// profile with the score it gives each, with `ran` left none.
///
/// # Errors
///
/// Says which `trash_id` the guides do not hold.
pub fn resolved(trash_id: &str, guide: &Guide) -> Result<Intended, String> {
    let profile = guide
        .profiles
        .iter()
        .find(|profile| profile.trash_id == trash_id)
        .ok_or_else(|| format!("the guides hold no quality profile {trash_id}"))?;
    let formats: BTreeMap<&str, &GuideFormat> = guide
        .formats
        .iter()
        .map(|format| (format.trash_id.as_str(), format))
        .collect();
    let held = profile.format_items.values().map(String::as_str).chain(
        guide
            .groups
            .iter()
            .flat_map(|group| group.given(&profile.name)),
    );
    let set = profile
        .trash_score_set
        .as_deref()
        .filter(|set| !set.is_empty());
    let mut synced = BTreeSet::new();
    let mut scores = BTreeMap::new();
    for id in held {
        let format = formats
            .get(id)
            .ok_or_else(|| format!("the guides hold no custom format {id}"))?;
        synced.insert(format.name.clone());
        let score = set
            .and_then(|set| format.trash_scores.get(set))
            .or_else(|| format.trash_scores.get(DEFAULT_SCORES));
        if let Some(score) = score {
            scores.insert(format.name.clone(), *score);
        }
    }
    Ok(Intended {
        formats: synced.into_iter().collect(),
        profiles: vec![IntendedProfile {
            name: profile.name.clone(),
            minimum: profile.minimum,
            cutoff: profile.cutoff,
            scores: scores
                .into_iter()
                .map(|(format, score)| FormatScore { format, score })
                .collect(),
        }],
        ran: None,
    })
}

#[cfg(test)]
mod tests;
