//! Checks the external corpus scorer. Every sentence here is invented.

#[path = "support/corpus_score.rs"]
mod corpus_score;
#[allow(dead_code)]
#[path = "support/correction_score.rs"]
mod correction_score;

use corpus_score::{
    CorpusCounts, CorpusItem, CorpusReport, EditCounts, parse_corpus, score_corpus_item,
};

const CORPUS: &str = r#"[
  {"id": "two-refs", "kind": "error", "category": "mixed", "source": "invented", "tags": ["lowercase"],
   "input": "i recieved two parcel", "accept": ["I received two parcels.", "i received two parcels"]},
  {"id": "casual", "kind": "control", "category": "clean", "source": "invented",
   "input": "lol ok see you there", "accept": ["lol ok see you there"]}
]"#;

fn items() -> Vec<CorpusItem> {
    parse_corpus(CORPUS)
}

fn error(output: &str) -> CorpusCounts {
    score_corpus_item(&items()[0].item, output, false)
}

fn control(output: &str) -> CorpusCounts {
    score_corpus_item(&items()[1].item, output, false)
}

fn edits(matched: usize, missed: usize, extra: usize) -> EditCounts {
    EditCounts {
        matched,
        missed,
        extra,
    }
}

#[test]
fn every_reference_counts_as_an_exact_fix() {
    for (output, punctuation, case) in [
        ("I received two parcels.", edits(1, 0, 0), edits(1, 0, 0)),
        ("i received two parcels", edits(0, 0, 0), edits(0, 0, 0)),
    ] {
        let counts = error(output);
        assert_eq!((counts.exact, counts.wrong), (1, 0), "{output}");
        assert_eq!(counts.words, edits(2, 0, 0));
        assert_eq!(counts.punctuation, punctuation);
        assert_eq!(counts.case, case);
    }
}

#[test]
fn partial_missed_and_wrong_items_are_distinct() {
    let partial = error("i received two parcel");
    assert_eq!((partial.partial, partial.words), (1, edits(1, 1, 0)));

    let missed = error("i recieved two parcel");
    assert_eq!((missed.missed, missed.words), (1, edits(0, 2, 0)));

    // A different fix for a marked word is extra, but not away from an error.
    let other_word = error("i relieved two parcels");
    assert_eq!((other_word.wrong, other_word.words), (1, edits(1, 1, 1)));
    assert_eq!(other_word.extra_elsewhere, 0);

    let unrelated = error("we received two parcels");
    assert_eq!((unrelated.wrong, unrelated.words), (1, edits(2, 0, 1)));

    let spacing = error("i received  two parcels");
    assert_eq!((spacing.exact, spacing.wrong), (0, 1));
}

#[test]
fn a_fix_beside_a_missing_word_or_full_stop_is_partial() {
    let items = parse_corpus(
        r#"[{"id": "side", "kind": "error", "category": "mixed",
            "input": "he go shop tomorow", "accept": ["He goes to the shop tomorrow."]}]"#,
    );
    let item = &items[0].item;
    let one_word = score_corpus_item(item, "he go shop tomorrow", false);
    assert_eq!((one_word.partial, one_word.words), (1, edits(1, 2, 0)));
    assert_eq!(one_word.punctuation, edits(0, 1, 0));
    let verb = score_corpus_item(item, "he goes shop tomorow", false);
    assert_eq!((verb.partial, verb.words), (1, edits(1, 2, 0)));
    let full = score_corpus_item(item, "He goes to the shop tomorrow.", false);
    assert_eq!((full.exact, full.words), (1, edits(3, 0, 0)));
    assert_eq!(full.case, edits(1, 0, 0));
}

#[test]
fn a_split_or_joined_word_beside_another_mistake_is_its_own_edit() {
    // Each output fixes one of two mistakes that sit side by side.
    for (input, reference, outputs) in [
        (
            "we saw alot tody",
            "we saw a lot today",
            ["we saw a lot tody", "we saw alot today"],
        ),
        (
            "it ran with out troble",
            "it ran without trouble",
            ["it ran without troble", "it ran with out trouble"],
        ),
        (
            "smal in side pocket",
            "small inside pocket",
            ["small in side pocket", "smal inside pocket"],
        ),
        // Both sides have three words, so the words do not pair up in order.
        (
            "he kept alot in side",
            "he kept a lot inside",
            ["he kept a lot in side", "he kept alot inside"],
        ),
        // Two joined words side by side are two edits.
        (
            "we met some one out side",
            "we met someone outside",
            ["we met someone out side", "we met some one outside"],
        ),
        (
            "an un-ruly kidd",
            "an unruly kid",
            ["an unruly kidd", "an un-ruly kid"],
        ),
    ] {
        let row = serde_json::json!([{
            "id": "beside", "kind": "error", "category": "mixed",
            "input": input, "accept": [reference],
        }]);
        let items = parse_corpus(&row.to_string());
        let item = &items[0].item;
        for output in outputs {
            let one = score_corpus_item(item, output, false);
            assert_eq!((one.partial, one.wrong), (1, 0), "{input} -> {output}");
            assert_eq!(one.words, edits(1, 1, 0), "{input} -> {output}");
        }
        let both = score_corpus_item(item, reference, false);
        assert_eq!((both.exact, both.words), (1, edits(2, 0, 0)), "{input}");
        // A different change to the same words is still wrong.
        let other = score_corpus_item(item, &format!("{input} then"), false);
        assert_eq!((other.wrong, other.words.extra), (1, 1), "{input}");
    }
}

#[test]
fn an_extra_edit_away_from_marked_errors_is_counted() {
    let items = parse_corpus(
        r#"[{"id": "far", "kind": "error", "category": "typing",
            "input": "Teh blue boat sank near the old pier.",
            "accept": ["The blue boat sank near the old pier."]}]"#,
    );
    let counts = score_corpus_item(
        &items[0].item,
        "The blue boat sank near the new pier.",
        false,
    );
    assert_eq!(counts.words, edits(1, 0, 1));
    assert_eq!((counts.wrong, counts.extra_elsewhere), (1, 1));
    assert_eq!(items[0].source, "unknown");
}

#[test]
fn case_only_changes_stay_out_of_the_other_counts() {
    // Only "i" changed, so the item is still a miss.
    let cased = error("I recieved two parcel");
    assert_eq!((cased.missed, cased.wrong), (1, 0));
    assert_eq!(cased.words, edits(0, 2, 0));
    assert_eq!(cased.case.matched + cased.case.extra, 1);

    let capital = control("Lol ok see you there");
    assert_eq!((capital.controls_changed, capital.control_edits), (0, 0));
    assert_eq!(
        (capital.controls_case_only, capital.control_case_edits),
        (1, 1)
    );

    let both = control("Lol ok see you then");
    assert_eq!((both.controls_changed, both.control_edits), (1, 1));
    assert_eq!((both.controls_case_only, both.control_case_edits), (0, 1));

    let kept = control("lol ok see you there");
    assert_eq!(
        kept,
        CorpusCounts {
            controls: 1,
            ..CorpusCounts::default()
        }
    );
}

#[test]
fn curly_and_straight_apostrophes_match() {
    let items = parse_corpus(
        r#"[{"id": "curly", "kind": "error", "category": "typing",
            "input": "It’s teh last one.", "accept": ["It's the last one."]}]"#,
    );
    let counts = score_corpus_item(&items[0].item, "It’s the last one.", false);
    assert_eq!((counts.exact, counts.words), (1, edits(1, 0, 0)));
    assert_eq!(counts.case, edits(0, 0, 0));
}

#[test]
fn report_adds_up_by_source_category_and_tag() {
    let mut report = CorpusReport::default();
    let items = items();
    report.record(&items[0], "i received two parcels", false);
    report.record(&items[1], "Lol ok see you there", true);
    let all = report.group("all");
    assert_eq!((all.errors, all.controls, all.rejected), (1, 1, 1));
    assert_eq!(report.group("source invented"), all);
    assert_eq!(report.group("source invented / mixed").exact, 1);
    assert_eq!(report.group("category clean").controls_case_only, 1);
    assert_eq!(report.group("tag lowercase").errors, 1);
    report.print_summary("invented corpus");
}

#[test]
#[should_panic(expected = "must change more than case")]
fn an_error_that_only_changes_case_is_refused() {
    parse_corpus(
        r#"[{"id": "case", "kind": "error", "category": "typing",
            "input": "see you on monday", "accept": ["See you on Monday"]}]"#,
    );
}
