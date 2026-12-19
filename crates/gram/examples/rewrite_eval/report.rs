//! Markdown reports. Deterministic counts stay apart from reviewer ratings, and ratings are
//! joined to the requested tone only once they are complete.

use std::collections::BTreeMap;

use gram_core::Tone;

use crate::{
    blind::{Choice, KeyEntry, PairKey, PairRating, Rating, differing_factors},
    checks::{Transform, check},
    fixtures::tone_named,
    records::{Category, Run, Slot},
};

fn table(headers: &[&str], rows: Vec<Vec<String>>) -> String {
    let mut text = format!(
        "| {} |\n|{}|\n",
        headers.join(" | "),
        vec![" --- "; headers.len()].join("|")
    );
    for row in rows {
        text.push_str(&format!("| {} |\n", row.join(" | ")));
    }
    text
}

fn median(values: &mut [u64]) -> String {
    if values.is_empty() {
        return "n/a".into();
    }
    values.sort_unstable();
    let sum = u128::from(values[(values.len() - 1) / 2]) + u128::from(values[values.len() / 2]);
    if sum.is_multiple_of(2) {
        (sum / 2).to_string()
    } else {
        format!("{}.5", sum / 2)
    }
}

fn ms(value: Option<u64>) -> String {
    value.map_or("n/a".into(), |value| value.to_string())
}

fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        "n/a".into()
    } else {
        format!(
            "{part}/{whole} ({:.0}%)",
            part as f64 * 100.0 / whole as f64
        )
    }
}

fn of_tone(run: &Run, tone: Tone) -> impl Iterator<Item = &Slot> {
    run.reconciled
        .slots
        .iter()
        .filter(move |slot| slot.tone == tone)
}

fn manifest_lines(manifest: &crate::records::Manifest) -> String {
    let mut text = format!(
        "- Set: `{}` ({} passages, fixtures sha256 `{}`)\n- Provider: `{}`, model `{}`\n- Prompt: `{}` (source sha256 `{}`)\n- Deadline: {} s, seed {}\n",
        manifest.set,
        manifest.tasks,
        manifest.fixture_sha256,
        manifest.provider,
        manifest.model,
        manifest.prompt_label,
        manifest.prompt_source_sha256,
        manifest.deadline_secs,
        manifest.seed
    );
    for (key, value) in &manifest.settings {
        text.push_str(&format!("- {key}: {value}\n"));
    }
    text
}

fn rated<'a>(key: &'a [KeyEntry], ratings: &'a [Rating]) -> (BTreeMap<&'a str, &'a Rating>, usize) {
    let by_id: BTreeMap<&str, &Rating> = ratings
        .iter()
        .map(|rating| (rating.blind_id.as_str(), rating))
        .collect();
    let incomplete = key
        .iter()
        .filter(|entry| {
            !by_id
                .get(entry.blind_id.as_str())
                .is_some_and(|r| r.complete())
        })
        .count();
    (by_id, incomplete)
}

pub fn run_report(
    run: &Run,
    subjective: Option<(&[KeyEntry], &[Rating])>,
    allow_partial: bool,
) -> Result<String, String> {
    if let Some((key, ratings)) = subjective {
        let (_, incomplete) = rated(key, ratings);
        if incomplete > 0 && !allow_partial {
            return Err(format!(
                "{incomplete} of {} answers are not fully rated. Finish rating before the requested tones are revealed, or pass --allow-partial",
                key.len()
            ));
        }
    }
    let tasks = run.set.tasks.len();
    let mut out = String::from("# Rewrite evaluation report\n\n");
    out.push_str(&manifest_lines(&run.manifest));
    out.push_str(&format!(
        "\nThe full grid contains {tasks} passages × {} tones = {} requested rewrites.\n",
        Tone::ALL.len(),
        run.reconciled.slots.len()
    ));

    // Completion.
    out.push_str("\n## Completion\n\n");
    let mut rows = Vec::new();
    let mut failures: BTreeMap<String, usize> = BTreeMap::new();
    for tone in Tone::ALL {
        let mut count = BTreeMap::new();
        for slot in of_tone(run, tone) {
            *count.entry(slot.category()).or_insert(0usize) += 1;
            if let (Category::Failed | Category::Incomplete, Some(error)) = (
                slot.category(),
                slot.record().and_then(|r| r.error.as_ref()),
            ) {
                *failures
                    .entry(format!(
                        "{} · {:?} · {error}",
                        tone.label(),
                        slot.category()
                    ))
                    .or_default() += 1;
            }
        }
        let get = |category| count.get(&category).copied().unwrap_or(0).to_string();
        rows.push(vec![
            tone.label().into(),
            tasks.to_string(),
            get(Category::Ok),
            get(Category::Failed),
            get(Category::Incomplete),
            get(Category::Empty),
            get(Category::Missing),
            get(Category::Conflict),
        ]);
    }
    out.push_str(&table(
        &[
            "Tone",
            "Requested",
            "Complete",
            "Failed",
            "Incomplete",
            "Empty",
            "Missing",
            "Conflicting",
        ],
        rows,
    ));
    out.push_str(
        "\nFailed: error before any text. Incomplete: text, then an error or the deadline. Empty: ended without text. Missing: no record. Conflicting: several different records for one passage and tone. None of these is scored as a sendable answer.\n",
    );
    for (what, number) in &failures {
        out.push_str(&format!("- {what}: {number}\n"));
    }
    let copies: usize = run
        .reconciled
        .slots
        .iter()
        .map(|slot| match &slot.cell {
            crate::records::Cell::Answered { copies, .. } => *copies,
            _ => 0,
        })
        .sum();
    out.push_str(&format!(
        "- Identical duplicate lines collapsed: {copies}\n- Records for passages or tones this set does not have, outside the grid: {}\n",
        run.reconciled.unexpected.len()
    ));
    for slot in &run.reconciled.slots {
        if let crate::records::Cell::Conflict(records) = &slot.cell {
            out.push_str(&format!(
                "- Conflict: {} · {} has {} different records and is not scored\n",
                slot.task,
                slot.tone.label(),
                records.len()
            ));
        }
    }

    // Latency.
    out.push_str("\n## Latency (milliseconds)\n\n");
    let mut rows = Vec::new();
    for tone in Tone::ALL {
        let mut first: Vec<u64> = of_tone(run, tone)
            .filter_map(|slot| slot.record().and_then(|r| r.first_text_ms))
            .collect();
        let mut done: Vec<u64> = of_tone(run, tone)
            .filter_map(Slot::answer)
            .map(|record| record.complete_ms)
            .collect();
        rows.push(vec![
            tone.label().into(),
            first.len().to_string(),
            median(&mut first),
            ms(first.last().copied()),
            done.len().to_string(),
            median(&mut done),
            ms(done.last().copied()),
        ]);
    }
    out.push_str(&table(
        &[
            "Tone",
            "n first text",
            "first median",
            "first max",
            "n complete",
            "complete median",
            "complete max",
        ],
        rows,
    ));
    out.push_str("\nFirst text counts complete and incomplete answers that showed text. Completion counts only complete answers. Conflicting cells are excluded from both.\n");

    // Deterministic checks.
    out.push_str("\n## Deterministic checks\n\nThese raise leads for a reviewer. A passing answer can still lose a condition; a flag can be a harmless rewording.\n\n");
    let mut rows = Vec::new();
    let mut flag_table: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    let mut leads = Vec::new();
    for (column, tone) in Tone::ALL.into_iter().enumerate() {
        let (mut answered, mut flagged, mut not_transformed, mut kept, mut needless) =
            (0, 0, 0, 0, 0);
        let (mut filler_total, mut filler_left) = (0, 0);
        for slot in of_tone(run, tone) {
            let Some(answer) = slot.answer() else {
                continue;
            };
            let task = run
                .set
                .tasks
                .iter()
                .find(|t| t.id == slot.task)
                .expect("task");
            let findings = check(task, tone, &answer.text);
            answered += 1;
            flagged += usize::from(!findings.flags.is_empty());
            not_transformed += usize::from(findings.transform == Transform::NotTransformed);
            kept += usize::from(findings.transform == Transform::KeptFit);
            needless += usize::from(findings.needless_edit);
            filler_total += findings.filler_total;
            filler_left += findings.filler_left;
            for flag in &findings.flags {
                flag_table.entry(flag.code).or_default()[column] += 1;
            }
            if !findings.flags.is_empty() {
                let details: Vec<String> = findings
                    .flags
                    .iter()
                    .map(|flag| format!("{} ({})", flag.code, flag.detail))
                    .collect();
                leads.push(format!(
                    "- {} · {}: {}",
                    slot.task,
                    tone.label(),
                    details.join("; ")
                ));
            }
        }
        rows.push(vec![
            tone.label().into(),
            answered.to_string(),
            percent(flagged, answered),
            not_transformed.to_string(),
            kept.to_string(),
            needless.to_string(),
            if tone == Tone::Concise {
                format!(
                    "{} of {filler_total} phrases dropped",
                    filler_total - filler_left
                )
            } else {
                "n/a".into()
            },
        ]);
    }
    out.push_str(&table(
        &[
            "Tone",
            "Complete answers",
            "With a flag",
            "Returned unchanged but needs the tone",
            "Kept an already-fitting source",
            "Needless edit of a fitting source",
            "Concise filler",
        ],
        rows,
    ));
    if !flag_table.is_empty() {
        out.push('\n');
        out.push_str(&table(
            &["Flag", "Concise", "Friendly", "Formal"],
            flag_table
                .iter()
                .map(|(code, n)| {
                    vec![
                        (*code).into(),
                        n[0].to_string(),
                        n[1].to_string(),
                        n[2].to_string(),
                    ]
                })
                .collect(),
        ));
        out.push_str("\nLeads to read:\n\n");
        out.push_str(&leads.join("\n"));
        out.push('\n');
    }

    // Subjective, only after ratings are in.
    out.push_str("\n## Blind ratings\n\n");
    match subjective {
        None => out.push_str(
            "No ratings supplied. Run `blind`, rate `blind/ratings.template.jsonl` without the key, then pass it with `--ratings`.\n",
        ),
        Some((key, ratings)) => out.push_str(&subjective_section(run, key, ratings)?),
    }
    Ok(out)
}

fn subjective_section(run: &Run, key: &[KeyEntry], ratings: &[Rating]) -> Result<String, String> {
    let (by_id, incomplete) = rated(key, ratings);
    let mut out = format!("{incomplete} of {} answers are unrated.\n\n", key.len());
    let mut rows = Vec::new();
    let mut critical = Vec::new();
    let mut adjudicate = Vec::new();
    for tone in Tone::ALL {
        let (mut done, mut ok, mut unsure, mut bad, mut readability, mut matched, mut sendable) =
            (0usize, 0usize, 0usize, 0usize, 0u32, 0usize, 0usize);
        for entry in key
            .iter()
            .filter(|entry| tone_named(&entry.tone) == Some(tone))
        {
            let Some(rating) = by_id.get(entry.blind_id.as_str()).filter(|r| r.complete()) else {
                continue;
            };
            done += 1;
            let meaning = rating.meaning.expect("complete");
            ok += usize::from(meaning == crate::blind::Meaning::Ok);
            unsure += usize::from(meaning == crate::blind::Meaning::Unsure);
            bad += usize::from(meaning.critical());
            readability += u32::from(rating.readability.expect("complete"));
            matched += usize::from(rating.tone_heard.expect("complete").matches(tone));
            sendable +=
                usize::from(rating.sendable == Some(true) && meaning == crate::blind::Meaning::Ok);
            let task = run
                .set
                .tasks
                .iter()
                .find(|t| t.id == entry.task)
                .expect("task");
            let answer = run
                .reconciled
                .slots
                .iter()
                .find(|slot| slot.task == entry.task && slot.tone == tone)
                .and_then(Slot::answer)
                .expect("keyed answers exist");
            if meaning.critical() {
                critical.push(format!(
                    "- {} · {}: {:?}. {}",
                    entry.task,
                    tone.label(),
                    meaning,
                    rating.note
                ));
            }
            let findings = check(task, tone, &answer.text);
            if meaning == crate::blind::Meaning::Ok
                && findings.flags.iter().any(|f| {
                    matches!(
                        f.code,
                        "anchor_missing" | "forbidden_pattern" | "lost_literal" | "placeholder"
                    )
                })
            {
                adjudicate.push(format!(
                    "- {} · {}: rated `ok` but flagged; check it again",
                    entry.task,
                    tone.label()
                ));
            }
        }
        rows.push(vec![
            tone.label().into(),
            run.set.tasks.len().to_string(),
            done.to_string(),
            ok.to_string(),
            unsure.to_string(),
            bad.to_string(),
            if done == 0 {
                "n/a".into()
            } else {
                format!("{:.1}", f64::from(readability) / done as f64)
            },
            percent(matched, done),
            percent(sendable, run.set.tasks.len()),
        ]);
    }
    out.push_str(&table(
        &[
            "Tone",
            "Requested",
            "Fully rated",
            "Meaning ok",
            "Unsure",
            "Critical meaning failure",
            "Mean readability (1-5)",
            "Heard as requested",
            "Sendable unchanged, of all requested",
        ],
        rows,
    ));
    out.push_str("\nSendable counts only answers rated sendable with meaning marked `ok`. Its denominator is every requested rewrite, so failed, incomplete, missing and unrated answers count against it.\n");
    if !critical.is_empty() {
        out.push_str("\nCritical meaning failures:\n\n");
        out.push_str(&critical.join("\n"));
        out.push('\n');
    }
    if !adjudicate.is_empty() {
        out.push_str("\nRated `ok` although a check flagged a retained meaning:\n\n");
        out.push_str(&adjudicate.join("\n"));
        out.push('\n');
    }
    Ok(out)
}

// ---------------------------------------------------------------- pairs

pub fn pair_report(
    key: &PairKey,
    ratings: &[PairRating],
    allow_partial: bool,
) -> Result<String, String> {
    let by_id: BTreeMap<&str, &PairRating> =
        ratings.iter().map(|r| (r.pair_id.as_str(), r)).collect();
    let incomplete = key
        .reviewed
        .iter()
        .filter(|entry| {
            !by_id
                .get(entry.pair_id.as_str())
                .is_some_and(|r| r.complete())
        })
        .count();
    if incomplete > 0 && !allow_partial {
        return Err(format!(
            "{incomplete} of {} pairs are not fully rated; finish them or pass --allow-partial",
            key.reviewed.len()
        ));
    }
    let mut out = String::from("# Paired comparison\n\nBaseline:\n\n");
    out.push_str(&manifest_lines(&key.baseline));
    out.push_str("\nCandidate:\n\n");
    out.push_str(&manifest_lines(&key.candidate));
    let factors = differing_factors(&key.baseline, &key.candidate);
    out.push_str(&format!(
        "\nFactors that differ: {}.\n",
        if factors.is_empty() {
            "none".into()
        } else {
            factors.join(", ")
        }
    ));
    if factors.len() > 1 {
        out.push_str(
            "**More than one factor differs, so a difference cannot be credited to one change.**\n",
        );
    }
    out.push_str("\n## By tone\n\n");
    let mut rows = Vec::new();
    for tone in Tone::ALL {
        let label = tone.label();
        let total = key.reviewed.iter().filter(|e| e.tone == label).count()
            + key.identical.iter().filter(|(_, t)| t == label).count()
            + key.unavailable.iter().filter(|u| u.tone == label).count();
        let identical = key.identical.iter().filter(|(_, t)| t == label).count();
        let unavailable = key.unavailable.iter().filter(|u| u.tone == label).count();
        let (mut cand_better, mut base_better, mut both, mut original, mut neither) =
            (0, 0, 0, 0, 0);
        let (mut unrated, mut cand_bad, mut base_bad, mut new_critical, mut rejected) =
            (0, 0, 0, 0, 0);
        let (mut cand_send, mut base_send) = (0, 0);
        for entry in key.reviewed.iter().filter(|e| e.tone == label) {
            let Some(rating) = by_id.get(entry.pair_id.as_str()).filter(|r| r.complete()) else {
                unrated += 1;
                continue;
            };
            let a_is_candidate = entry.a_is == "candidate";
            let (cand_meaning, base_meaning, cand_sendable, base_sendable) = if a_is_candidate {
                (
                    rating.meaning_a,
                    rating.meaning_b,
                    rating.sendable_a,
                    rating.sendable_b,
                )
            } else {
                (
                    rating.meaning_b,
                    rating.meaning_a,
                    rating.sendable_b,
                    rating.sendable_a,
                )
            };
            let cand_critical = cand_meaning.is_some_and(|m| m.critical());
            let base_critical = base_meaning.is_some_and(|m| m.critical());
            cand_bad += usize::from(cand_critical);
            base_bad += usize::from(base_critical);
            new_critical += usize::from(cand_critical && !base_critical);
            cand_send += usize::from(
                cand_sendable == Some(true) && cand_meaning == Some(crate::blind::Meaning::Ok),
            );
            base_send += usize::from(
                base_sendable == Some(true) && base_meaning == Some(crate::blind::Meaning::Ok),
            );
            match rating.choice.expect("complete") {
                Choice::A if rating.meaning_a.is_some_and(|meaning| meaning.critical()) => {
                    rejected += 1
                }
                Choice::B if rating.meaning_b.is_some_and(|meaning| meaning.critical()) => {
                    rejected += 1
                }
                Choice::Both if cand_critical || base_critical => rejected += 1,
                Choice::A if a_is_candidate => cand_better += 1,
                Choice::B if !a_is_candidate => cand_better += 1,
                Choice::A | Choice::B => base_better += 1,
                Choice::Both => both += 1,
                Choice::Original => original += 1,
                Choice::Neither => neither += 1,
            }
        }
        rows.push(vec![
            label.into(),
            total.to_string(),
            identical.to_string(),
            unavailable.to_string(),
            unrated.to_string(),
            cand_better.to_string(),
            base_better.to_string(),
            both.to_string(),
            original.to_string(),
            neither.to_string(),
            rejected.to_string(),
            format!("{cand_bad} / {base_bad}"),
            new_critical.to_string(),
            format!("{cand_send} / {base_send}"),
        ]);
    }
    out.push_str(&table(
        &[
            "Tone",
            "Pairs",
            "Identical (tie)",
            "Unavailable",
            "Unrated",
            "Candidate better",
            "Baseline better",
            "Equal",
            "Original better",
            "Neither",
            "Preference rejected",
            "Critical failures cand / base",
            "New critical in candidate",
            "Rated sendable cand / base",
        ],
        rows,
    ));
    out.push_str("\nA preference for an answer with a critical meaning failure is rejected. Identical and unavailable pairs have no ratings and do not enter the sendable counts. Unavailable pairs have a failed, incomplete, empty, missing or conflicting answer on one side and are listed below.\n");
    for item in &key.unavailable {
        out.push_str(&format!(
            "- {} · {}: baseline {}, candidate {}\n",
            item.task, item.tone, item.baseline, item.candidate
        ));
    }
    Ok(out)
}
