//! `[coverage.evidence.<name>]`: what the markers naming `[evidence: <name>]` rest on, checked once
//! for every command that reads the manifest.

use super::{
    diff::{git_output, renames_from_base, resolved_base},
    markers, production_sources_below, validate_evidence_locked,
};
use serde::Deserialize;
use sha2::Digest as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// How the digests of `sources` were taken. A ccid that does not know the way refuses the record.
#[derive(Debug, Deserialize, Clone, Copy)]
pub enum Hashed {
    /// SHA-256 of the file's bytes without the lines of its markers (see [`digest`]).
    #[serde(rename = "sha256-without-markers")]
    WithoutMarkers,
}

/// One `[coverage.evidence.<name>]` table.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    /// Pointer at the reviewed justification.
    #[serde(default)]
    pub doc: Option<String>,
    /// Needed with `sources`.
    #[serde(default)]
    pub hashed: Option<Hashed>,
    /// Repository-relative path to digest.
    #[serde(default)]
    pub sources: BTreeMap<String, String>,
    /// As `evidence_locked` of an exclusion.
    #[serde(default)]
    pub locked: Option<toml::Value>,
}

/// The SHA-256 of a source file without its marker lines, so that writing or moving a marker breaks
/// no evidence. Only comments that are markers are left out, never text in a string or a macro body;
/// a file without markers has the digest of its bytes.
pub(crate) fn digest(bytes: &[u8]) -> String {
    let kept = std::str::from_utf8(bytes)
        .ok()
        .and_then(markers::without_markers);
    let bytes = kept.as_deref().map_or(bytes, str::as_bytes);
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The markers of the repository, each with its file.
pub(crate) type Found = Vec<(String, markers::Marker)>;

/// Every record holds, every name a marker gives has one, and every record is named. Returns the
/// markers read on the way.
pub(crate) fn check(
    root: &Path,
    records: &BTreeMap<String, Proof>,
    ignores: &[String],
) -> Result<Found, String> {
    for (name, record) in records {
        holds(root, record).map_err(|error| format!("evidence `{name}`: {error}"))?;
    }
    let mut named = BTreeSet::new();
    let mut found = Vec::new();
    for file in production_sources_below(root, root, ignores)? {
        let Ok(text) = fs::read_to_string(root.join(&file)) else {
            continue;
        };
        for marker in markers::markers(&file, &text)? {
            if let Some(name) = &marker.evidence {
                if !records.contains_key(name) {
                    return Err(format!("{file}:{}: unknown evidence `{name}`", marker.at));
                }
                named.insert(name.clone());
            }
            found.push((file.clone(), marker));
        }
    }
    match records.keys().find(|name| !named.contains(*name)) {
        Some(name) => Err(format!("evidence `{name}`: no marker names it")),
        None => Ok(found),
    }
}

/// What a marker excuses and why, wherever its line stands.
fn identity(marker: &markers::Marker) -> String {
    let excuse = match marker.excuse {
        markers::Excuse::Line => "line".to_owned(),
        markers::Excuse::Lines(count) => format!("{count} lines"),
        markers::Excuse::Arm { value, .. } => format!("{value} arm"),
    };
    format!(
        "{excuse}\n{}\n{}\n{}",
        marker.targets.join(","),
        marker.source,
        marker.reason
    )
}

/// The lines that name the markers the base of the diff gate does not have, and give the total.
/// A notice: where there is no base, it says so and nothing is refused.
pub(crate) fn notice(
    root: &Path,
    found: &Found,
    previous_tip: Option<&str>,
    ignores: &[String],
) -> Vec<String> {
    if found.is_empty() {
        return Vec::new();
    }
    let total = found.len();
    let base = match resolved_base(root, None, previous_tip, ignores) {
        Ok((base, _)) => base,
        Err(reason) => {
            return vec![format!(
                "Coverage markers: {total}; which are new cannot be told: {reason}"
            )]
        }
    };
    let moved: BTreeMap<String, String> = renames_from_base(root, &base)
        .unwrap_or_default()
        .into_iter()
        .map(|(old, new)| (new, old))
        .collect();
    let mut before: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut new = Vec::new();
    for (file, marker) in found {
        let known = before.entry(file).or_insert_with(|| {
            let old = moved.get(file).unwrap_or(file);
            git_output(root, &["show", &format!("{base}:./{old}")])
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|text| markers::markers(old, &text).ok())
                .map(|markers| markers.iter().map(identity).collect())
                .unwrap_or_default()
        });
        match known.iter().position(|one| *one == identity(marker)) {
            Some(index) => {
                known.swap_remove(index);
            }
            None => new.push(format!(
                "New coverage marker: {file}:{} {}",
                marker.at, marker.reason
            )),
        }
    }
    let base = &base[..base.len().min(12)];
    let mut output = vec![format!(
        "Coverage markers: {total}, of them new since {base}: {}",
        new.len()
    )];
    output.append(&mut new);
    output
}

fn holds(root: &Path, record: &Proof) -> Result<(), String> {
    if record.doc.as_deref().is_none_or(str::is_empty)
        && record.sources.is_empty()
        && record.locked.is_none()
    {
        return Err("it holds no `doc`, `sources` or `locked`".to_owned());
    }
    if !record.sources.is_empty() && record.hashed.is_none() {
        return Err("`sources` need `hashed = \"sha256-without-markers\"`".to_owned());
    }
    for (file, expected) in &record.sources {
        let path = super::absolutize(Path::new(file), root);
        if path.strip_prefix(root).is_err() {
            return Err(format!("`{file}` is outside the repository"));
        }
        let bytes = fs::read(&path).map_err(|error| format!("`{file}`: {error}"))?;
        if digest(&bytes) != *expected {
            return Err(format!("`{file}` changed; review it"));
        }
    }
    match &record.locked {
        Some(locked) => validate_evidence_locked(locked, root),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
