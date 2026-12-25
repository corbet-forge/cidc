//! `ccid coverage migrate-exclusions`: write markers for the listed exclusions, take the moved
//! entries out of the manifest and name what stays. Writes nothing unless the markers read back
//! as exactly what the entries excused.

use super::{
    absolutize, markers, production_path, proof, validate_exclusion, Exclusion, ManifestFile,
    Target,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    str::FromStr,
};
use toml_edit::{DocumentMut, Item, Table, Value};

/// The branch locations `[line, col, end_line, end_col]` of each file in one raw JSON report.
type Locations = BTreeMap<String, BTreeSet<[u64; 4]>>;

/// One excused place: file, line of the code without any marker, target, and `(block, id)`.
type Place = (String, u64, String, Option<(u64, u64)>);

/// The files to write and what to say about them.
#[derive(Debug)]
pub(crate) struct Migration {
    pub files: Vec<(String, String)>,
    pub manifest: String,
    pub output: Vec<String>,
}

pub(crate) fn locations(root: &Path, raw: &serde_json::Value) -> Result<Locations, String> {
    let mut found = Locations::new();
    for unit in raw["data"].as_array().into_iter().flatten() {
        for item in unit["files"].as_array().into_iter().flatten() {
            let Some(name) = item["filename"].as_str() else {
                continue;
            };
            let Ok(file) = production_path(&absolutize(Path::new(name), root), root) else {
                continue;
            };
            for branch in item["branches"].as_array().into_iter().flatten() {
                let mut location = [0; 4];
                for (index, slot) in location.iter_mut().enumerate() {
                    *slot = branch[index]
                        .as_u64()
                        .ok_or("the report has a branch without a location")?;
                }
                found.entry(file.clone()).or_default().insert(location);
            }
        }
    }
    Ok(found)
}

/// The `(true|false, condition)` of an arm entry: the text the marker names its branch by.
fn arm_of(
    entry: &Exclusion,
    file: &str,
    row: &str,
    reports: &BTreeMap<String, Locations>,
) -> Result<(bool, String), String> {
    let table = entry.branch.as_ref().and_then(toml::Value::as_table);
    let number = |key: &str| {
        table
            .and_then(|table| table.get(key))
            .and_then(toml::Value::as_integer)
            .and_then(|value| u64::try_from(value).ok())
            .ok_or("the arm has no block and id")
    };
    let (block, id) = (number("block")?, number("id")?);
    if id / 2 != block {
        return Err("the arm's id does not belong to its block".to_owned());
    }
    let mut place = None;
    for target in &entry.targets {
        let report = reports
            .get(target)
            .ok_or(format!("an arm, and no report for `{target}`"))?;
        let on_line: Vec<[u64; 4]> = report
            .get(file)
            .into_iter()
            .flatten()
            .filter(|location| location[0] == entry.line as u64)
            .copied()
            .collect();
        let here = *on_line
            .get(block as usize)
            .ok_or(format!("the `{target}` report has no such branch"))?;
        if on_line.iter().filter(|other| other[1] == here[1]).count() > 1 {
            return Err("several branches start at one place".to_owned());
        }
        if place.is_some_and(|other: [u64; 4]| other[1] != here[1]) {
            return Err("the targets put the branch at different places".to_owned());
        }
        place = Some(here);
    }
    let [line, column, end_line, end_column] = place.ok_or("an arm without targets")?;
    let start = column as usize - 1;
    let rest = row
        .get(start..)
        .ok_or("the branch starts outside its line")?;
    // The branch's own text where that is unique on the line, else all that follows.
    let own = (line == end_line)
        .then(|| row.get(start..end_column as usize - 1))
        .flatten()
        .filter(|own| !own.is_empty() && occurrences(row, own) == 1);
    let condition = own.unwrap_or(rest).trim_end();
    if condition.is_empty() || occurrences(row, condition) != 1 {
        return Err("no text names the branch once on its line".to_owned());
    }
    Ok((id % 2 == 0, condition.to_owned()))
}

fn occurrences(row: &str, text: &str) -> usize {
    row.char_indices()
        .filter(|(index, _)| row[*index..].starts_with(text))
        .count()
}

/// The evidence an entry rests on beside its own file, as a record; `None` without any.
fn record(entry: &Exclusion) -> Option<Table> {
    let mut table = Table::new();
    if let Some(doc) = &entry.evidence {
        table["doc"] = toml_edit::value(doc.as_str());
    }
    let sources: BTreeMap<&str, &str> = entry
        .evidence_sources
        .as_ref()
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter(|(file, _)| **file != entry.file)
        .filter_map(|(file, digest)| Some((file.as_str(), digest.as_str()?)))
        .collect();
    if !sources.is_empty() {
        table["hashed"] = toml_edit::value("sha256-without-markers");
        let mut inline = toml_edit::InlineTable::new();
        for (file, digest) in sources {
            inline.insert(file, digest.into());
        }
        table["sources"] = toml_edit::value(inline);
    }
    let locked = entry
        .evidence_locked
        .as_ref()
        .and_then(toml::Value::as_table);
    if let Some(locked) = locked.filter(|locked| !locked.is_empty()) {
        let mut inline = toml_edit::InlineTable::new();
        for (name, identity) in locked {
            let mut one = toml_edit::InlineTable::new();
            for (key, value) in identity.as_table().into_iter().flatten() {
                one.insert(key, value.as_str().unwrap_or_default().into());
            }
            inline.insert(name, Value::InlineTable(one));
        }
        table["locked"] = toml_edit::value(inline);
    }
    (!table.is_empty()).then_some(table)
}

/// A name for a record: the anchor of its document, else `evidence`, numbered where taken.
fn name(entry: &Exclusion, taken: &BTreeSet<String>) -> String {
    let anchor: String = entry
        .evidence
        .as_deref()
        .and_then(|doc| doc.split_once('#'))
        .map_or("evidence", |(_, anchor)| anchor)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
        .collect();
    let anchor = if anchor.is_empty() {
        "evidence".to_owned()
    } else {
        anchor
    };
    std::iter::once(anchor.clone())
        .chain((2..).map(|number| format!("{anchor}-{number}")))
        .find(|name| !taken.contains(name))
        .expect("a free number")
}

/// `text` with `lines` inserted before their 1-based line numbers, indented like that line, or one
/// level deeper where it closes a block, as rustfmt has it.
fn insert(text: &str, lines: &BTreeMap<u64, Vec<String>>) -> String {
    let mut out = String::new();
    for (row, number) in text.split_inclusive('\n').zip(1u64..) {
        let code = row.trim_start_matches([' ', '\t']);
        let mut indent = row[..row.len() - code.len()].to_owned();
        if code.starts_with(['}', ')', ']']) {
            indent.push_str("    ");
        }
        let end = if row.ends_with("\r\n") { "\r\n" } else { "\n" };
        for marker in lines.get(&number).into_iter().flatten() {
            out.push_str(&format!("{indent}{marker}{end}"));
        }
        out.push_str(row);
    }
    out
}

/// The line numbers the inserted markers take in the new text.
fn inserted_at(lines: &BTreeMap<u64, Vec<String>>) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    for (number, markers) in lines {
        for _ in markers {
            let above = out.len() as u64;
            out.insert(number + above);
        }
    }
    out
}

/// Every place the markers of `text` excuse, with lines counted without the `added` ones: the
/// numbers the entries and the reports use.
fn places(
    file: &str,
    text: &str,
    reports: &BTreeMap<String, Locations>,
    added: &BTreeSet<u64>,
) -> Result<Vec<Place>, String> {
    let found = markers::markers(file, text)?;
    let mut out = Vec::new();
    for marker in &found {
        let above = added.range(..marker.line).count() as u64;
        let line = marker.line - above;
        for target in &marker.targets {
            let arm =
                match marker.excuse {
                    markers::Excuse::Arm { value, column } => {
                        let block = reports.get(target).and_then(|report| report.get(file)).map(
                            |locations| {
                                locations
                                    .iter()
                                    .filter(|location| location[0] == line && location[1] < column)
                                    .count() as u64
                            },
                        );
                        block.map(|block| (block, 2 * block + u64::from(!value)))
                    }
                    _ => None,
                };
            out.push((file.to_owned(), line, target.clone(), arm));
        }
    }
    Ok(out)
}

/// The marker line for one entry, or why the entry has to stay.
fn marker(
    entry: &Exclusion,
    text: &str,
    reports: &BTreeMap<String, Locations>,
    evidence: Option<&str>,
) -> Result<String, String> {
    if entry.evidence_packages.is_some() {
        return Err("`evidence_packages` has no form in a record".to_owned());
    }
    let row = text
        .split('\n')
        .nth(entry.line as usize - 1)
        .ok_or("the line is not in the file")?
        .trim_end_matches('\r');
    let reason = entry
        .reason
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if reason.contains("[evidence:") {
        return Err("the reason holds `[evidence:`".to_owned());
    }
    let targets = entry.targets.join(", ");
    let mut marker = match entry.branch {
        None => format!("// ccid:uncovered({targets}) {reason}"),
        Some(_) => {
            let (value, condition) = arm_of(entry, &entry.file, row, reports)?;
            let condition = condition.replace('\\', "\\\\").replace('"', "\\\"");
            format!("// ccid:uncovered-arm({targets}; {value}; \"{condition}\") {reason}")
        }
    };
    if let Some(name) = evidence {
        marker.push_str(&format!(" [evidence: {name}]"));
    }
    // Alone at its place it must bind to its line: not so inside a string or a comment.
    let line = entry.line as u64;
    let alone = insert(text, &BTreeMap::from([(line, vec![marker.clone()])]));
    let bound = markers::markers(&entry.file, &alone)?
        .iter()
        .any(|found| found.at == line && found.line == line + 1);
    if !bound {
        return Err("no comment can stand above this line".to_owned());
    }
    Ok(marker)
}

pub(crate) fn migrate(
    root: &Path,
    manifest: &str,
    reports: &BTreeMap<String, Locations>,
) -> Result<Migration, String> {
    let parsed: ManifestFile = toml::from_str(manifest).map_err(|error| error.to_string())?;
    let config = parsed.coverage.unwrap_or_default();
    let mut document: DocumentMut = manifest.parse().map_err(|error| format!("{error}"))?;
    for entry in &config.exclusions {
        validate_exclusion(entry, root)?;
        if let Some(target) = entry
            .targets
            .iter()
            .find(|target| Target::from_str(target).is_err())
        {
            return Err(format!("unknown target `{target}`"));
        }
    }

    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    // Records by their content, so that entries resting on the same share one.
    let mut records: BTreeMap<String, (String, Table)> = BTreeMap::new();
    let mut taken: BTreeSet<String> = config.evidence.keys().cloned().collect();
    let mut inserted: BTreeMap<String, BTreeMap<u64, Vec<String>>> = BTreeMap::new();
    let mut expected: Vec<Place> = Vec::new();
    let mut moved = Vec::new();
    let mut stays = Vec::new();
    for (index, entry) in config.exclusions.iter().enumerate() {
        let file = entry.file.clone();
        if !texts.contains_key(&file) {
            let text =
                fs::read_to_string(root.join(&file)).map_err(|error| format!("{file}: {error}"))?;
            texts.insert(file.clone(), text);
        }
        let record = record(entry);
        let key = record.as_ref().map(ToString::to_string);
        let named = key.as_ref().map(|key| match records.get(key) {
            Some((name, _)) => name.clone(),
            None => name(entry, &taken),
        });
        match marker(entry, &texts[&file], reports, named.as_deref()) {
            Ok(marker) => {
                if let (Some(key), Some(table), Some(name)) = (key, record, named) {
                    taken.insert(name.clone());
                    records.entry(key).or_insert((name, table));
                }
                let line = entry.line as u64;
                inserted
                    .entry(file.clone())
                    .or_default()
                    .entry(line)
                    .or_default()
                    .push(marker);
                let arm = entry.branch.as_ref().map(|branch| {
                    let number = |key| branch[key].as_integer().unwrap_or_default() as u64;
                    (number("block"), number("id"))
                });
                for target in &entry.targets {
                    expected.push((file.clone(), line, target.clone(), arm));
                }
                moved.push(index);
            }
            Err(reason) => stays.push((index, reason)),
        }
    }

    let mut files = Vec::new();
    for (file, lines) in &inserted {
        let text = &texts[file];
        let new = insert(text, lines);
        expected.extend(places(file, text, reports, &BTreeSet::new())?);
        let mut read = places(file, &new, reports, &inserted_at(lines))?;
        let mut wanted: Vec<Place> = expected
            .iter()
            .filter(|place| place.0 == *file)
            .cloned()
            .collect();
        read.sort();
        wanted.sort();
        if read != wanted {
            return Err(format!(
                "{file}: the markers do not read back as the entries; nothing is written"
            ));
        }
        if proof::digest(new.as_bytes()) != proof::digest(text.as_bytes()) {
            return Err(format!(
                "{file}: the markers change its digest; nothing is written"
            ));
        }
        files.push((file.clone(), new));
    }

    // What stays in the list moves down with the markers written above it.
    let mut shifted = BTreeMap::new();
    for (index, _) in &stays {
        let entry = &config.exclusions[*index];
        let Some(lines) = inserted.get(&entry.file) else {
            continue;
        };
        let above: usize = lines
            .range(..=entry.line as u64)
            .map(|(_, m)| m.len())
            .sum();
        let line = entry.line as usize + above;
        let context = entry.context.as_ref().and_then(|_| {
            let (_, text) = files.iter().find(|(file, _)| *file == entry.file)?;
            let rows = text.split('\n').skip(line - 2).take(3);
            Some(
                rows.map(|row| row.trim_end_matches('\r'))
                    .collect::<toml_edit::Array>(),
            )
        });
        shifted.insert(*index, (line as i64, context));
    }

    if !moved.is_empty() {
        let coverage = document["coverage"]
            .as_table_mut()
            .ok_or("`[coverage]` is no table")?;
        let list = coverage
            .get_mut("exclusions")
            .and_then(Item::as_array_of_tables_mut)
            .ok_or("only `[[coverage.exclusions]]` tables can be moved")?;
        for (index, (line, context)) in &shifted {
            let table = list.get_mut(*index).ok_or("an entry is gone")?;
            table["line"] = toml_edit::value(*line);
            if let Some(context) = context {
                table["context"] = toml_edit::value(context.clone());
            }
        }
        for index in moved.iter().rev() {
            list.remove(*index);
        }
        if list.is_empty() {
            coverage.remove("exclusions");
        }
        if !records.is_empty() {
            let evidence = coverage.entry("evidence").or_insert_with(|| {
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            });
            let evidence = evidence
                .as_table_mut()
                .ok_or("`coverage.evidence` is no table")?;
            for (name, table) in records.into_values() {
                evidence.insert(&name, Item::Table(table));
            }
        }
    }
    let mut output = vec![format!(
        "Moved {} exclusions into markers; {} stay. Run `cargo fmt --check`.",
        moved.len(),
        stays.len()
    )];
    output.extend(stays.iter().map(|(index, reason)| {
        let entry = &config.exclusions[*index];
        let line = shifted.get(index).map_or(entry.line, |(line, _)| *line);
        format!("Stays: {}:{line} {reason}", entry.file)
    }));
    Ok(Migration {
        files,
        manifest: document.to_string(),
        output,
    })
}

#[cfg(test)]
mod tests;
