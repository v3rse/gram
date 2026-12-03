use std::collections::HashMap;

use regex::Match;
use serde_json::Value;

use crate::{Correction, CorrectionError};

enum Label {
    Keep,
    Delete,
    Append(String),
    Replace(String),
    Capitalize,
    Uppercase,
    Suffix { old: String, new: String },
    Verb(String),
}

impl Label {
    fn parse(label: &str) -> Option<Self> {
        Some(match label {
            "$KEEP" | "@@UNKNOWN@@" | "@@PADDING@@" => Self::Keep,
            "$DELETE" => Self::Delete,
            "$TRANSFORM_CASE_CAPITAL" => Self::Capitalize,
            "$TRANSFORM_CASE_UPPER" => Self::Uppercase,
            _ => {
                if let Some(value) = label.strip_prefix("$APPEND_") {
                    Self::Append(value.to_owned())
                } else if let Some(value) = label.strip_prefix("$REPLACE_") {
                    Self::Replace(value.to_owned())
                } else if let Some(value) = label.strip_prefix("$TRANSFORM_VERB_") {
                    Self::Verb(value.to_owned())
                } else {
                    let (old, new) = label.strip_prefix("$TRANSFORM_SUF_")?.split_once('_')?;
                    Self::Suffix {
                        old: old.to_owned(),
                        new: new.to_owned(),
                    }
                }
            }
        })
    }
}

pub(super) struct Decoder {
    labels: Vec<Label>,
    // Form names (e.g. VB_VBZ) and source words index the inflected form.
    verbs: HashMap<String, HashMap<String, String>>,
}

impl Decoder {
    pub(super) fn load(config: &[u8], vocab: &str) -> Result<Self, CorrectionError> {
        let config: Value =
            serde_json::from_slice(config).map_err(|_| CorrectionError::InvalidOutput)?;
        let labels = config["id2label"]
            .as_object()
            .filter(|labels| labels.len() == 990)
            .ok_or(CorrectionError::InvalidOutput)?;
        let labels = (0..labels.len())
            .map(|index| {
                labels
                    .get(&index.to_string())
                    .and_then(Value::as_str)
                    .and_then(Label::parse)
                    .ok_or(CorrectionError::InvalidOutput)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut verbs: HashMap<String, HashMap<String, String>> = HashMap::new();
        for row in vocab.lines().filter(|row| !row.is_empty()) {
            let (words, form) = row.split_once(':').ok_or(CorrectionError::InvalidOutput)?;
            let (source, target) = words
                .split_once('_')
                .ok_or(CorrectionError::InvalidOutput)?;
            verbs
                .entry(form.to_owned())
                .or_default()
                .insert(source.to_owned(), target.to_owned());
        }
        Ok(Self { labels, verbs })
    }

    pub(super) fn label_count(&self) -> usize {
        self.labels.len()
    }

    pub(super) fn edits(
        &self,
        text: &str,
        words: &[Match<'_>],
        tags: &[Option<usize>],
    ) -> Vec<Correction> {
        let mut edits = Vec::new();
        let first = words[0].start();
        if let Some(Label::Append(value)) = tags[0].map(|index| &self.labels[index]) {
            edits.push(Correction::new(first..first, format!("{value} ")));
        }
        for (word, tag) in words.iter().zip(&tags[1..]) {
            if let Some(tag) = tag
                && let Some(edit) = self.edit(text, *word, &self.labels[*tag], first)
            {
                edits.push(edit);
            }
        }
        edits
    }

    fn edit(&self, text: &str, word: Match<'_>, label: &Label, first: usize) -> Option<Correction> {
        let range = word.range();
        let value = word.as_str();
        let replacement = match label {
            Label::Keep => return None,
            Label::Delete => {
                let mut range = range;
                if range.start > first && text.as_bytes()[range.start - 1] == b' ' {
                    range.start -= 1;
                }
                return Some(Correction::new(range, ""));
            }
            Label::Append(value) => {
                let separator = if matches!(value.as_str(), "." | "," | "!" | "?" | ";" | ":") {
                    ""
                } else {
                    " "
                };
                return Some(Correction::new(
                    range.end..range.end,
                    format!("{separator}{value}"),
                ));
            }
            Label::Replace(value) => value.clone(),
            Label::Capitalize => {
                let mut chars = value.chars();
                let mut result = chars.next()?.to_uppercase().collect::<String>();
                result.push_str(chars.as_str());
                result
            }
            Label::Uppercase => value.to_uppercase(),
            Label::Suffix { old, new } => format!("{}{new}", value.strip_suffix(old)?),
            Label::Verb(form) => self.verbs.get(form)?.get(value)?.clone(),
        };
        (replacement != value).then(|| Correction::new(range, replacement))
    }
}
