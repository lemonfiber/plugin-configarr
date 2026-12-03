use lemonfiber_ports::service::{FormatScore, IntendedProfile};
use serde_json::json;

use super::{resolved, Guide, GuideFormat, GuideGroup, GuideProfile};

const PROFILE: &str = "72dae194fc92bf828f32cde7744e51a1";

fn profile(value: &serde_json::Value) -> GuideProfile {
    serde_json::from_value(value.clone()).unwrap_or_else(|why| unreachable!("{why}"))
}

fn format(trash_id: &str, name: &str, scores: &serde_json::Value) -> GuideFormat {
    serde_json::from_value(json!({"trash_id": trash_id, "name": name, "trash_scores": scores}))
        .unwrap_or_else(|why| unreachable!("{why}"))
}

fn group(value: &serde_json::Value) -> GuideGroup {
    serde_json::from_value(value.clone()).unwrap_or_else(|why| unreachable!("{why}"))
}

fn web() -> GuideProfile {
    profile(&json!({
        "trash_id": PROFILE,
        "name": "WEB-1080p",
        "minFormatScore": 0,
        "cutoffFormatScore": 10000,
        "trash_score_set": "sqp-1-1080p",
        "formatItems": {"AMZN": "amzn", "Extras": "extras"}
    }))
}

fn formats() -> Vec<GuideFormat> {
    vec![
        format("amzn", "AMZN", &json!({"default": 70, "sqp-1-1080p": 90})),
        format("extras", "Extras", &json!({"default": -10000})),
        format("unscored", "Unscored", &json!({})),
        format("required", "Required", &json!({"default": 5})),
        format("chosen", "Chosen", &json!({"default": 6})),
        format("optional", "Optional", &json!({"default": 7})),
    ]
}

fn members() -> serde_json::Value {
    json!([
        {"trash_id": "required", "name": "Required", "required": true},
        {"trash_id": "chosen", "name": "Chosen", "required": false, "default": "true"},
        {"trash_id": "optional", "name": "Optional", "required": false, "default": false}
    ])
}

fn scored(format: &str, score: i32) -> FormatScore {
    FormatScore {
        format: format.to_owned(),
        score,
    }
}

#[test]
fn a_profile_takes_its_own_formats_scored_by_its_set_else_by_default() {
    let guide = Guide {
        profiles: vec![web()],
        formats: formats(),
        groups: Vec::new(),
    };

    let intended = resolved(PROFILE, &guide).unwrap_or_else(|why| unreachable!("{why}"));

    assert_eq!(intended.formats, ["AMZN", "Extras"]);
    assert_eq!(intended.ran, None);
    assert_eq!(
        intended.profiles,
        [IntendedProfile {
            name: "WEB-1080p".to_owned(),
            minimum: 0,
            cutoff: 10000,
            scores: vec![scored("AMZN", 90), scored("Extras", -10000)],
        }]
    );
}

#[test]
fn a_default_group_naming_the_profile_gives_its_required_and_default_formats() {
    let guide = Guide {
        profiles: vec![web()],
        formats: formats(),
        groups: vec![
            group(&json!({"default": "true", "custom_formats": members(),
                "quality_profiles": {"include": {"WEB-1080p": PROFILE}}})),
            group(&json!({"default": true, "custom_formats": [
                {"trash_id": "unscored", "name": "Unscored", "required": true}],
                "quality_profiles": {"include": {"WEB-1080p": PROFILE}}})),
        ],
    };

    let intended = resolved(PROFILE, &guide).unwrap_or_else(|why| unreachable!("{why}"));

    assert_eq!(
        intended.formats,
        ["AMZN", "Chosen", "Extras", "Required", "Unscored"]
    );
    let [held] = intended.profiles.as_slice() else {
        unreachable!("{:?}", intended.profiles);
    };
    assert_eq!(
        held.scores,
        [
            scored("AMZN", 90),
            scored("Chosen", 6),
            scored("Extras", -10000),
            scored("Required", 5)
        ]
    );
}

#[test]
fn a_group_that_is_off_by_default_or_names_the_profile_otherwise_gives_nothing() {
    let guide = Guide {
        profiles: vec![web()],
        formats: formats(),
        groups: vec![
            group(&json!({"custom_formats": members(),
                "quality_profiles": {"include": {"WEB-1080p": PROFILE}}})),
            group(&json!({"default": "True", "custom_formats": members(),
                "quality_profiles": {"include": {"WEB-1080p": PROFILE}}})),
            group(&json!({"default": "false", "custom_formats": members(),
                "quality_profiles": {"include": {"WEB-1080p": PROFILE}}})),
            group(&json!({"default": "true", "custom_formats": members(),
                "quality_profiles": {"include": {"Other": PROFILE}}})),
            group(&json!({"default": "true", "custom_formats": members()})),
        ],
    };

    let intended = resolved(PROFILE, &guide).unwrap_or_else(|why| unreachable!("{why}"));

    assert_eq!(intended.formats, ["AMZN", "Extras"]);
}

#[test]
fn a_profile_without_a_score_set_scores_by_default() {
    let guide = Guide {
        profiles: vec![profile(
            &json!({"trash_id": PROFILE, "name": "Unset", "minFormatScore": 1,
                "cutoffFormatScore": 2, "formatItems": {"AMZN": "amzn"}}),
        )],
        formats: formats(),
        groups: Vec::new(),
    };
    let empty = Guide {
        profiles: vec![profile(
            &json!({"trash_id": PROFILE, "name": "Empty", "minFormatScore": 1,
                "cutoffFormatScore": 2, "trash_score_set": "", "formatItems": {"AMZN": "amzn"}}),
        )],
        ..guide.clone()
    };

    for guide in [guide, empty] {
        let intended = resolved(PROFILE, &guide).unwrap_or_else(|why| unreachable!("{why}"));
        let [held] = intended.profiles.as_slice() else {
            unreachable!("{:?}", intended.profiles);
        };
        assert_eq!(held.scores, [scored("AMZN", 70)]);
    }
}

#[test]
fn a_trash_id_the_guides_do_not_hold_exactly_is_refused() {
    let guide = Guide {
        profiles: vec![web()],
        formats: formats(),
        groups: Vec::new(),
    };
    let missing = Guide {
        formats: vec![format("amzn", "AMZN", &json!({}))],
        ..guide.clone()
    };

    assert_eq!(
        resolved(&PROFILE.to_ascii_uppercase(), &guide).err(),
        Some(format!(
            "the guides hold no quality profile {}",
            PROFILE.to_ascii_uppercase()
        ))
    );
    assert_eq!(
        resolved(PROFILE, &missing).err(),
        Some("the guides hold no custom format extras".to_owned())
    );
}

#[test]
fn a_group_member_without_its_required_flag_is_not_a_guide_group() {
    let read: Result<GuideGroup, _> =
        serde_json::from_value(json!({"custom_formats": [{"trash_id": "x", "name": "X"}]}));

    assert!(read.is_err());
}
