//! Patch the two series values in the existing JSON text. Keeping the raw
//! records also avoids materializing and cloning the whole library per batch.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

use anyhow::Result;
use heronite_data::json_store;
use heronite_data::library::metadata_key;
use heronite_data::models::CollectionGameMetadata;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::{agrees_with_saved_ids, launchbox_match, same_release, Change};
use crate::gamedb::ID;

type Object<'a> = HashMap<String, &'a RawValue>;

#[derive(Deserialize)]
struct Records<'a> {
    #[serde(borrow)]
    games: Object<'a>,
}

// All spans come from RawValues borrowed directly from `text` by serde_json.
// A replacement touches the value token alone. Insertions precede the first
// property and copy its whitespace, preserving every existing byte.
struct Fields<'a> {
    raw: &'a str,
    values: Object<'a>,
}

impl<'a> Fields<'a> {
    fn parse(raw: &'a RawValue) -> Result<Self> {
        let raw = raw.get();
        Ok(Self { raw, values: serde_json::from_str(raw)? })
    }

    fn set(&self, text: &str, key: &'static str, json: String) -> (Range<usize>, String) {
        if let Some(value) = self.values.get(key) {
            let token = value.get();
            let start = token.as_ptr() as usize - text.as_ptr() as usize;
            return (start..start + token.len(), json);
        }
        let pos = self.raw.as_ptr() as usize - text.as_ptr() as usize + 1;
        let body = &self.raw[1..];
        let indent = &body[..body.len() - body.trim_start().len()];
        let comma = if self.values.is_empty() { "" } else { "," };
        (pos..pos, format!("{indent}\"{key}\": {json}{comma}"))
    }
}

fn series_edits(text: &str, row: &RawValue, series: &str, edits: &mut Vec<(Range<usize>, String)>) -> Result<()> {
    let fields = Fields::parse(row)?;
    edits.push(fields.set(text, "series", serde_json::to_string(series)?));
    if let Some(sources) = fields.values.get("fieldSources") {
        edits.push(Fields::parse(sources)?.set(text, "series", serde_json::to_string(ID)?));
    } else {
        edits.push(fields.set(text, "fieldSources", serde_json::json!({"series": ID}).to_string()));
    }
    Ok(())
}

fn apply(text: &str, mut edits: Vec<(Range<usize>, String)>) -> Option<String> {
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut result = String::with_capacity(text.len());
    let mut previous = 0;
    for (range, json) in edits {
        result.push_str(&text[previous..range.start]);
        result.push_str(&json);
        previous = range.end;
    }
    result.push_str(&text[previous..]);
    Some(result)
}

pub(super) fn flush(path: &Path, changes: &mut Vec<Change<'_>>) -> Result<usize> {
    if changes.is_empty() {
        return Ok(0);
    }
    json_store::update_existing_text(path, |text| {
        let doc: Records<'_> = serde_json::from_str(text)?;
        let mut edits = Vec::new();
        let mut count = 0;
        for change in changes.drain(..) {
            let Some(row) = doc.games.get(&change.key) else { continue };
            let md: CollectionGameMetadata = serde_json::from_str(row.get())?;
            if md.app_name == change.game.app_name
                && change.key == metadata_key(&md.runner, &md.app_name)
                && launchbox_match(&md).as_ref() == Some(&change.matched)
                && same_release(&md, &change.matched, &change.release, change.game)
                && agrees_with_saved_ids(&md, change.id)
            {
                series_edits(text, row, &change.series, &mut edits)?;
                count += 1;
            }
        }
        Ok((apply(text, edits), count))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_changes_series_tokens_in_noncanonical_json() {
        let doc = r#"{ "games" : { "g\u0061me" : {"legacy":[1.00,1e+02,"\u0061"], "series" : null , "fieldSources" : { "series":"old" } }, "other" : { "x":42.0 } } }"#;
        let records: Records<'_> = serde_json::from_str(doc).unwrap();
        let mut edits = Vec::new();
        series_edits(doc, records.games["game"], "One \"Series\"", &mut edits).unwrap();
        assert_eq!(apply(doc, edits).unwrap(), doc.replace("null", r#""One \"Series\"""#).replace("\"old\"", "\"gamedb\""));
    }

    #[test]
    fn adds_both_missing_fields_and_keeps_the_existing_property_bytes() {
        let doc = "{\r\n  \"appName\" : \"unchanged\"\r\n}";
        let mut edits = Vec::new();
        series_edits(doc, serde_json::from_str(doc).unwrap(), "Series", &mut edits).unwrap();
        let changed = apply(doc, edits).unwrap();
        assert!(changed.ends_with(&doc[1..]));
        let value: serde_json::Value = serde_json::from_str(&changed).unwrap();
        assert_eq!(value, serde_json::json!({"appName":"unchanged", "series":"Series", "fieldSources":{"series":"gamedb"}}));
    }
}
