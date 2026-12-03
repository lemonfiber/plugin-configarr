//! Configarr, told the preset each curator's quality profiles are held to by the
//! configuration it reads on each run.
//!
//! The adapter rewrites `config.yml` in Configarr's configuration directory, which it
//! shares, through the kit's shared-directory helper: the section of the curator asked
//! about is pointed at it, enabled, and its include and quality sizes named for the
//! preset, and nothing else changes. A section no curator was pointed at stays
//! disabled. The curator's key goes into `secrets.yml` beside it, owner-only, named by
//! `!secret`. The first line of a `config.yml` the adapter writes carries the digest of
//! the rest, so one whose digest no longer holds and that is not the one the plugin
//! ships is someone's own: it is named in the refusal and never written over. The
//! presets applied are kept beside it. Configarr runs at the times its schedule names
//! and reads its configuration when it starts, so a preset applied is in force on its
//! next run, which a restart owes it.
//!
//! What a preset holds a curator to is read from the guides Configarr clones beside its
//! configuration, resolved as Configarr resolves the template the preset names, and when
//! it last synced a curator from the report it writes at the end of each run, which
//! names every instance it synced.

pub mod catalogue;
pub mod guidance;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use lemonfiber_adapter_kit::shared::{Shared, SharedName, Unshared};
use lemonfiber_ports::media::preset::Preset;
use lemonfiber_ports::media::Kind;
use lemonfiber_ports::service::{
    Applied, Catalogued, Edited, Failure, Intended, Profiled, Reapplied, Syncing,
};
use sha2::{Digest as _, Sha256};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use self::catalogue::{resolved, Guide};
use self::guidance::{guidance, holds, instances, pointed, rewrite, section};

/// What a failure names Configarr as.
const SERVICE: &str = "Configarr";

/// The file Configarr reads its configuration from.
pub const CONFIGURATION: &str = "config.yml";

/// The file Configarr reads every `!secret` from.
pub const SECRETS: &str = "secrets.yml";

/// The presets the adapter applied, by the media type of each curator.
pub const PRESETS: &str = "lemonfiber-presets.json";

/// The report Configarr writes at the end of each run, as the plugin's manifest names it.
pub const REPORT: &str = "diff-report.json";

/// Where Configarr keeps its clone of the guides' files, beneath its configuration
/// directory: the first step is the root its manifest gives it for every repository.
pub const GUIDES: [&str; 4] = ["repos", "trash-guides", "docs", "json"];

/// The directories of the guides Configarr reads quality profiles, custom formats and
/// custom format groups from, beneath a curator's.
const GUIDE_KINDS: (&str, &str, &str) = ("quality-profiles", "cf", "cf-groups");

/// What the name of every guide file Configarr reads ends in.
const GUIDE_FILE: &str = "json";

/// The most bytes of guide files read for one curator, so guides grown without bound
/// are answered unreadable rather than held.
const LARGEST_GUIDES: usize = 32 * 1024 * 1024;

/// The configuration the plugin ships.
const SHIPPED: &str = include_str!("../config/configarr/config.yml");

/// What the first line of a configuration the adapter wrote starts with, before the
/// digest of the rest.
const MARK: &str = "# lemonfiber wrote this; sha256 ";

/// The mode of `secrets.yml`, which carries every curator's key: Configarr's alone.
const SECRET: u32 = 0o600;

/// The mode of the files that carry nothing secret.
const READABLE: u32 = 0o644;

/// The longest key a curator is reached with.
const LONGEST_KEY: usize = 128;

/// The longest host a curator is reached on.
const LONGEST_HOST: usize = 253;

/// The largest configuration an edit carries, as the core reads one.
const LARGEST_EDIT: usize = 64 * 1024;

/// One instance a report names as synced.
#[derive(Debug, serde::Deserialize)]
struct Reported {
    #[serde(rename = "arrType")]
    arr: String,
    #[serde(rename = "instanceName")]
    name: String,
}

/// What Configarr's report holds of a run.
#[derive(Debug, serde::Deserialize)]
struct Report {
    #[serde(rename = "generatedAt")]
    generated: String,
    #[serde(rename = "dryRun")]
    dry_run: bool,
    instances: Vec<Reported>,
}

/// What `config.yml` holds.
enum Held {
    /// A configuration the adapter may rewrite: the one it wrote or the shipped one.
    Ours(String),
    /// Someone's own, whole.
    Theirs(String),
}

/// One Configarr, told what to hold each curator to through its configuration
/// directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configarr {
    directory: PathBuf,
}

impl Configarr {
    /// The Configarr whose configuration directory is shared at `directory`.
    #[must_use]
    pub fn at(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
        }
    }

    /// Whether Configarr's configuration directory is there to write.
    pub async fn answers(&self) -> bool {
        tokio::fs::metadata(&self.directory)
            .await
            .is_ok_and(|held| held.is_dir())
    }

    /// What `file` holds, or none where it is not there.
    async fn read(&self, file: &str) -> Result<Option<String>, Failure> {
        Shared::at(&self.directory)
            .read(&SharedName::new(file).map_err(unshared)?)
            .await
            .map_err(unshared)?
            .map(|bytes| {
                String::from_utf8(bytes).map_err(|_| refused(&format!("{file} is not text")))
            })
            .transpose()
    }

    /// Write `contents` to `file` with `mode`, in one step.
    async fn put(&self, file: &str, contents: String, mode: u32) -> Result<(), Failure> {
        Shared::at(&self.directory)
            .write(
                &SharedName::new(file).map_err(unshared)?,
                contents.into_bytes(),
                mode,
            )
            .await
            .map_err(unshared)
    }

    /// What `config.yml` holds: the shipped file where there is none.
    async fn held(&self) -> Result<Held, Failure> {
        let Some(held) = self.read(CONFIGURATION).await? else {
            return Ok(Held::Ours(SHIPPED.to_owned()));
        };
        if let Some(rest) = ours(&held) {
            return Ok(Held::Ours(rest.to_owned()));
        }
        if held == SHIPPED {
            return Ok(Held::Ours(held));
        }
        Ok(Held::Theirs(held))
    }

    /// The configuration as the adapter may rewrite it; refused naming the file where it
    /// is someone's own.
    async fn configuration(&self) -> Result<String, Failure> {
        match self.held().await? {
            Held::Ours(configuration) => Ok(configuration),
            Held::Theirs(_) => Err(customised()),
        }
    }

    /// The presets last applied, or none where the file is not one the adapter can read,
    /// for writing over a hand edit.
    async fn presets_kept(&self) -> Result<BTreeMap<String, Preset>, Failure> {
        Ok(self
            .read(PRESETS)
            .await?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// Write `profiled` over `base`, with every preset of `presets` kept, and answer the
    /// configuration written.
    async fn write(
        &self,
        base: &str,
        profiled: &Profiled,
        mut presets: BTreeMap<String, Preset>,
    ) -> Result<String, Failure> {
        let (written, named, key) = rewritten(base, profiled)?;
        presets.insert(profiled.which.media_type().to_owned(), profiled.preset);
        let secrets = self.secrets(&named, key).await?;
        self.put(SECRETS, secrets, SECRET).await?;
        self.put(
            PRESETS,
            serde_json::to_string(&presets).unwrap_or_default(),
            READABLE,
        )
        .await?;
        self.put(CONFIGURATION, written.clone(), READABLE).await?;
        Ok(written)
    }

    /// The presets last applied, by media type; refused as customised where the file is
    /// not one the adapter wrote.
    async fn presets(&self) -> Result<BTreeMap<String, Preset>, Failure> {
        self.read(PRESETS)
            .await?
            .map(|text| serde_json::from_str(&text).map_err(|_| customised()))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    /// `secrets.yml` with the secret `name` holding `key`, every other line kept.
    async fn secrets(&self, name: &str, key: &str) -> Result<String, Failure> {
        let held = self.read(SECRETS).await?.unwrap_or_default();
        let mut out: Vec<&str> = held
            .lines()
            .filter(|line| {
                line.split_once(':')
                    .is_none_or(|(named, _)| named.trim() != name)
            })
            .collect();
        let ours = format!("{name}: \"{key}\"");
        out.push(&ours);
        Ok(out.join("\n") + "\n")
    }
}

impl Configarr {
    /// Every guide file Configarr reads in the directory `kind` beneath `guides`, the
    /// guides of `curator`, read as `T`; refused once the bytes `held` from the guides pass
    /// `largest`.
    async fn guide_files<T: serde::de::DeserializeOwned>(
        guides: &Shared,
        curator: &str,
        kind: &str,
        held: &mut usize,
        largest: usize,
    ) -> Result<Vec<T>, Unread> {
        let directory = guides.beneath(SharedName::new(kind)?);
        let mut read = Vec::new();
        for name in directory.names().await? {
            if !name.as_str().ends_with(GUIDE_FILE) {
                continue;
            }
            let bytes = directory.read(&name).await?.unwrap_or_default();
            *held += bytes.len();
            if *held > largest {
                return Err(Unread::Larger(largest));
            }
            read.push(
                serde_json::from_slice(&bytes).map_err(|why| Unread::NotGuide {
                    at: format!("{curator}/{kind}/{}", name.as_str()),
                    why: why.to_string(),
                })?,
            );
        }
        Ok(read)
    }

    /// The guides Configarr syncs the curator of `which` from, as its clone holds them.
    async fn guide(&self, which: Kind) -> Result<Guide, Unread> {
        let curator = section(which);
        let mut guides = Shared::at(&self.directory);
        for step in GUIDES.into_iter().chain([curator]) {
            guides = guides.beneath(SharedName::new(step)?);
        }
        let (profiles, formats, groups) = GUIDE_KINDS;
        let mut held = 0;
        Ok(Guide {
            profiles: Self::guide_files(&guides, curator, profiles, &mut held, LARGEST_GUIDES)
                .await?,
            formats: Self::guide_files(&guides, curator, formats, &mut held, LARGEST_GUIDES)
                .await?,
            groups: Self::guide_files(&guides, curator, groups, &mut held, LARGEST_GUIDES).await?,
        })
    }

    /// When Configarr last synced the curator of `which`, as `configuration` names its
    /// instances, in whole Unix seconds: none where no report is there, the last run was
    /// a dry run, or the run it reports synced none of them.
    async fn ran(&self, configuration: &str, which: Kind) -> Result<Option<i64>, Failure> {
        let Some(text) = self.read(REPORT).await? else {
            return Ok(None);
        };
        let unreported = || refused(&format!("{REPORT} is not a report Configarr writes"));
        let report: Report = serde_json::from_str(&text).map_err(|_| unreported())?;
        let named = instances(configuration, which);
        let arr = section(which).to_ascii_uppercase();
        let synced = report
            .instances
            .iter()
            .any(|one| one.arr == arr && named.contains(&one.name.as_str()));
        if report.dry_run || !synced {
            return Ok(None);
        }
        OffsetDateTime::parse(&report.generated, &Rfc3339)
            .map(|generated| Some(generated.unix_timestamp()))
            .map_err(|_| unreported())
    }
}

#[async_trait]
impl Syncing for Configarr {
    async fn apply(&self, profiled: &Profiled) -> Result<Applied, Failure> {
        let configuration = self.configuration().await?;
        let presets = self.presets().await?;
        self.write(&configuration, profiled, presets).await?;
        Ok(Applied::OnRestart)
    }

    async fn applied(&self, which: Kind) -> Result<Option<Preset>, Failure> {
        let configuration = self.configuration().await?;
        let Some(preset) = self.presets().await?.get(which.media_type()).copied() else {
            return Ok(None);
        };
        if holds(&configuration, which, preset) {
            Ok(Some(preset))
        } else {
            Err(customised())
        }
    }

    async fn edited(&self, profiled: &Profiled) -> Result<Option<Edited>, Failure> {
        let presets = self.presets_kept().await?;
        Ok(over(self.held().await?, profiled, &presets)?.1)
    }

    async fn intended(&self, profiled: &Profiled) -> Result<Catalogued, Failure> {
        let configuration = self.configuration().await?;
        let ran = self.ran(&configuration, profiled.which).await?;
        let profile = guidance(profiled.which, profiled.preset).profile();
        Ok(
            match self
                .guide(profiled.which)
                .await
                .map_err(|why| why.to_string())
                .and_then(|guide| resolved(profile, &guide))
            {
                Ok(intended) => Catalogued::Read {
                    intended: Intended { ran, ..intended },
                },
                Err(why) => Catalogued::Unreadable { why },
            },
        )
    }

    async fn reapply(&self, profiled: &Profiled) -> Result<Reapplied, Failure> {
        let presets = self.presets_kept().await?;
        let (base, replaced) = over(self.held().await?, profiled, &presets)?;
        self.write(&base, profiled, presets).await?;
        Ok(Reapplied {
            replaced,
            applied: Applied::OnRestart,
        })
    }
}

/// What putting `profiled` back over `held` starts from, and the hand edit it replaces
/// beside what it writes, or none where the configuration is the adapter's own.
fn over(
    held: Held,
    profiled: &Profiled,
    presets: &BTreeMap<String, Preset>,
) -> Result<(String, Option<Edited>), Failure> {
    let on_disk = match held {
        Held::Ours(configuration) => {
            rewritten(&configuration, profiled)?;
            return Ok((configuration, None));
        }
        Held::Theirs(on_disk) => on_disk,
    };
    if on_disk.len() > LARGEST_EDIT {
        return Err(refused(&format!(
            "{CONFIGURATION} is larger than the {LARGEST_EDIT} bytes an edit carries"
        )));
    }
    let base = put_back(presets, profiled.which);
    let (preset, _, _) = rewritten(&base, profiled)?;
    Ok((
        base,
        Some(Edited {
            path: CONFIGURATION.to_owned(),
            on_disk,
            preset,
        }),
    ))
}

/// `base` with the curator of `profiled` held to its preset, pointed at it and at its
/// secret, marked as the adapter's: the configuration, the secret's name and the key.
fn rewritten<'a>(base: &str, profiled: &'a Profiled) -> Result<(String, String, &'a str), Failure> {
    let base_url = address(&profiled.host, profiled.port)?;
    let key = key(&profiled.api_key)?;
    let named = format!("{}_api_key", section(profiled.which));
    let written = pointed(
        &rewrite(base, profiled.which, profiled.preset),
        profiled.which,
        &base_url,
        &named,
    );
    Ok((marked(&written), named, key))
}

/// The shipped configuration with every curator but `which` held to the preset kept for
/// it: what putting the profiles back over a hand edit starts from.
fn put_back(presets: &BTreeMap<String, Preset>, which: Kind) -> String {
    presets
        .iter()
        .filter_map(|(media_type, preset)| Some((Kind::for_media_type(media_type)?, *preset)))
        .filter(|(kind, _)| *kind != which)
        .fold(SHIPPED.to_owned(), |configuration, (kind, preset)| {
            rewrite(&configuration, kind, preset)
        })
}

/// The address a curator on `host` and `port` is reached at, where the host is a plain
/// name or address.
fn address(host: &str, port: u16) -> Result<String, Failure> {
    let plain = !host.is_empty()
        && host.len() <= LONGEST_HOST
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.'))
        && port != 0;
    if plain {
        Ok(format!("http://{host}:{port}"))
    } else {
        Err(refused(&format!(
            "{host:?} on port {port} is not a curator's address"
        )))
    }
}

/// `value`, where it is a key of letters and digits.
fn key(value: &str) -> Result<&str, Failure> {
    if !value.is_empty()
        && value.len() <= LONGEST_KEY
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        Ok(value)
    } else {
        Err(refused("a curator's key is not letters and digits"))
    }
}

/// `configuration`, its first line carrying the digest of the rest.
fn marked(configuration: &str) -> String {
    format!(
        "{MARK}{}\n{configuration}",
        hex::encode(Sha256::digest(configuration.as_bytes()))
    )
}

/// The configuration under the first line of `held`, where `held` is one the adapter
/// wrote and nobody has changed since.
fn ours(held: &str) -> Option<&str> {
    let (first, rest) = held.split_once('\n')?;
    let written = first.strip_prefix(MARK)?;
    (written == hex::encode(Sha256::digest(rest.as_bytes()))).then_some(rest)
}

/// The refusal of a configuration someone changed by hand.
fn customised() -> Failure {
    refused(&format!(
        "{CONFIGURATION} was changed by hand, so it is left as it is"
    ))
}

/// A refusal saying `detail`.
fn refused(detail: &str) -> Failure {
    Failure::Refused {
        service: SERVICE.to_owned(),
        detail: detail.to_owned(),
    }
}

/// Why the guides were not read, as the catalogue answers it unreadable.
enum Unread {
    /// A guide file or a directory on the way to it could not be read.
    Shared(Unshared),
    /// The guides held more than these bytes.
    Larger(usize),
    /// A guide file is not one Configarr reads.
    NotGuide {
        /// The file, beneath the guides.
        at: String,
        /// Why, as the reader says.
        why: String,
    },
}

impl From<Unshared> for Unread {
    fn from(why: Unshared) -> Self {
        Self::Shared(why)
    }
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shared(why) => write!(f, "{why}"),
            Self::Larger(largest) => {
                write!(f, "the guides are larger than the {largest} bytes read")
            }
            Self::NotGuide { at, why } => write!(f, "{at} is not a guide file: {why}"),
        }
    }
}

/// A file in Configarr's configuration directory that could not be reached: a link or
/// a file that is not plain is refused by name, and a directory that is not there to
/// read or write leaves Configarr unavailable.
fn unshared(why: Unshared) -> Failure {
    match why {
        Unshared::Failed(..) => Failure::Unavailable {
            service: SERVICE.to_owned(),
        },
        refusal => refused(&refusal.to_string()),
    }
}

#[cfg(test)]
mod tests;
