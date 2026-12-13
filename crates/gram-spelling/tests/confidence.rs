use futures::{TryStreamExt, executor::block_on};
use gram_core::{Correction, Corrector};
use gram_spelling::SpellingCorrector;

fn corrections(text: &str) -> Vec<Correction> {
    block_on(SpellingCorrector::new().correct(text).try_collect()).unwrap()
}

fn replacement(word: &str) -> Option<String> {
    let edits = corrections(word);
    assert!(edits.len() <= 1, "{word}: {edits:?}");
    edits.into_iter().next().map(|edit| edit.replacement)
}

/// Wrong suggestions GRAM-35 found on real text (`docs/review-dependencies.md`
/// on `gram-35-review`). Each is either corrected to the right word or dropped.
#[test]
fn review_found_wrong_suggestions_are_corrected_or_dropped() {
    let cases: &[(&str, &[&str])] = &[
        ("aple", &["apple"]),
        ("childrens", &["children", "children's"]),
        ("tonw", &["town"]),
        ("writting", &["writing"]),
        ("runned", &[]),
        ("buyed", &["bought"]),
        ("falled", &["fell"]),
        ("els", &[]),
        ("shelterd", &["sheltered"]),
        ("informations", &["information"]),
    ];
    for (word, allowed) in cases {
        match replacement(word) {
            None => {}
            Some(found) => assert!(
                allowed.contains(&found.as_str()),
                "{word} became {found}, expected one of {allowed:?} or no Correction"
            ),
        }
    }
}

#[test]
fn clear_typos_still_get_the_right_word() {
    for (typo, word) in [
        ("teh", "the"),
        ("adress", "address"),
        ("recieve", "receive"),
        ("definately", "definitely"),
        ("seperate", "separate"),
        ("beleive", "believe"),
        ("occured", "occurred"),
        ("stoped", "stopped"),
        ("helpfull", "helpful"),
        ("untill", "until"),
        ("dont", "don't"),
    ] {
        assert_eq!(replacement(typo).as_deref(), Some(word), "{typo}");
    }
}

#[test]
fn ties_between_equally_good_words_are_dropped() {
    // `which`, `with` and `wish` are all one edit from `wich`.
    for typo in ["wich", "ther", "wether"] {
        assert_eq!(replacement(typo), None, "{typo}");
    }
}

#[test]
fn a_common_word_missing_from_the_dictionaries_is_left_alone() {
    assert_eq!(replacement("covid"), None);
}

#[test]
fn a_dialect_specific_suggestion_is_dropped() {
    // `color` is American only and `colour` is British only.
    assert_eq!(replacement("colr"), None);
}

/// Scores a fixture of `typo right` lines. A line may list `right` once; the
/// right word may be an irregular form the engine cannot reach, so staying
/// silent is fine. Returns (right, dropped, wrong).
fn score(fixture: &str) -> (usize, usize, Vec<String>) {
    let (mut right, mut dropped, mut wrong) = (0, 0, Vec::new());
    for line in fixture.lines() {
        let (typo, word) = line.split_once(' ').unwrap();
        match replacement(typo) {
            Some(found) if found == word => right += 1,
            Some(found) => wrong.push(format!("{typo} -> {found} (not {word})")),
            None => dropped += 1,
        }
    }
    (right, dropped, wrong)
}

/// 104 common typos from `fixtures/typos.txt`: Harper's first suggestion was
/// wrong for 18 of them. None may be wrong now; a few may be dropped.
#[test]
fn common_typos_are_never_changed_to_a_wrong_word() {
    let mut right = 0;
    let mut wrong = Vec::new();
    for line in include_str!("fixtures/typos.txt").lines() {
        let (typo, word) = line.split_once(' ').unwrap();
        match replacement(typo) {
            Some(found) if found == word => right += 1,
            Some(found) => wrong.push(format!("{typo} -> {found} (not {word})")),
            None => {}
        }
    }
    assert!(wrong.is_empty(), "wrong Corrections: {wrong:#?}");
    assert!(right >= 90, "only {right} of 104 typos were corrected");
}

/// A wrong inflection of a known word (`writed`, from `write`) is not a
/// typo of a different word that shares its first letters (`writhed`).
#[test]
fn a_wrong_inflection_is_never_changed_to_a_similar_word() {
    for typo in ["writed", "goed", "teached", "thinked", "bringed", "knowed"] {
        assert_eq!(replacement(typo), None, "{typo}");
    }
}

/// A sentence goes through the same check: `writed` stays as it is.
#[test]
fn a_wrong_inflection_in_a_sentence_is_left_alone() {
    assert_eq!(corrections("I writed a letter yesterday."), []);
}

/// Four fixtures of `typo right` lines, written apart from `typos.txt`. The
/// engine must stay silent or give the right word; a few wrong words remain
/// where two words are about as close to the typo. Each ceiling is what the
/// rules in `confidence.rs` give today, so a new rule that adds a wrong word
/// fails here.
///
/// * `heldout.txt` (146): not used to tune the first rules. A look at its
///   first results led to the family check and the first-letter cost
///   (known wrong: `definatly` → `defiantly`).
/// * `heldout-2.txt` (107) and `heldout-3.txt` (94): read once the rules
///   existed, then used to add the irregular-verb list and the `-ies` rule.
/// * `heldout-4.txt` (85): written before those rules, not run or read until
///   they were final. It is the held-out set for GRAM-51 round 2.
#[test]
fn typo_sets_outside_the_tuning_fixture_stay_within_their_wrong_ceiling() {
    for (name, fixture, ceiling, floor) in [
        ("heldout.txt", include_str!("fixtures/heldout.txt"), 1, 100),
        (
            "heldout-2.txt",
            include_str!("fixtures/heldout-2.txt"),
            4,
            70,
        ),
        (
            "heldout-3.txt",
            include_str!("fixtures/heldout-3.txt"),
            2,
            60,
        ),
        (
            "heldout-4.txt",
            include_str!("fixtures/heldout-4.txt"),
            0,
            70,
        ),
    ] {
        let (right, dropped, wrong) = score(fixture);
        println!(
            "{name}: {right} right, {dropped} dropped, {} wrong of {}",
            wrong.len(),
            fixture.lines().count()
        );
        assert!(
            wrong.len() <= ceiling,
            "{name}: wrong Corrections: {wrong:#?}"
        );
        assert!(right >= floor, "{name}: only {right} typos were corrected");
    }
}

#[test]
fn sentence_initial_titlecase_typos_are_corrected_without_touching_names() {
    let apply = |input: &str| {
        let mut out = input.to_owned();
        let mut edits = corrections(input);
        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for edit in edits.into_iter().rev() {
            out.replace_range(edit.range, &edit.replacement);
        }
        out
    };
    assert_eq!(apply("Teh quick fox."), "The quick fox.");
    assert_eq!(apply("Helo there."), "Hello there.");
    assert_eq!(apply("Recieve the note."), "Receive the note.");
    assert_eq!(apply("Definately not."), "Definitely not.");
    assert_eq!(apply("Done. Teh next line."), "Done. The next line.");
    assert_eq!(
        apply("First line.\nSeperate line."),
        "First line.\nSeparate line."
    );
    assert_eq!(apply("\"Teh quote\""), "\"The quote\"");

    // Mid-sentence proper nouns, short sentence-initial names, multi-word names,
    // and ALLCAPS stay untouched.
    for untouched in [
        "We met Teh yesterday.",
        "Nana",
        "Thanks,\nNana",
        "Nana joined the call.",
        "Boateng shipped the release.",
        "Tunde reviewed the PR.",
        "Camila sent the link.",
        "Pooja updated the ticket.",
        "Manish checked the metrics.",
        "Noor fixed the layout.",
        "Femke wrote the notes.",
        "Lotte tested it live.",
        "Kasia opened the issue.",
        "Bartek merged the branch.",
        "Tomek ran the benchmark.",
        "Astro builds static sites.",
        "Turso hosts SQLite databases.",
        "Deel handles payroll.",
        "Noone arrived on time.",
        "Aswell joined the team.",
        "Infront reported earnings.",
        "Sory sent a message.",
        "Atlast is a project name.",
        "Sami went home.",
        "Lior wrote back.",
        "Mika left early.",
        "Kira joined today.",
        "Daria called us.",
        "Tarek reviewed it.",
        "Amina shipped the patch.",
        "Nikhil checked the logs.",
        "Renée Okafor sent it.",
        "Priya Raghunathan will join the call from Utrecht.",
        "Omarchy runs Hyprland.",
        "TEH stays uppercase.",
        "Teh Team met today.",
        "Teh-Foo is a product.",
    ] {
        assert_eq!(apply(untouched), untouched, "{untouched}");
    }
}

#[test]
fn fused_compound_typos_and_close_misspellings_are_split() {
    for (typo, expected) in [
        ("alot", "a lot"),
        ("everytime", "every time"),
        ("eveytime", "every time"),
        ("evrytime", "every time"),
        ("thankyou", "thank you"),
        ("atleast", "at least"),
        ("aswell", "as well"),
        ("eachother", "each other"),
        ("noone", "no one"),
        ("eventhough", "even though"),
        ("infact", "in fact"),
        ("infront", "in front"),
        ("ofcourse", "of course"),
    ] {
        assert_eq!(replacement(typo).as_deref(), Some(expected), "{typo}");
    }
    assert_eq!(
        corrections("Eveytime it rains, thanks alot."),
        vec![
            Correction::new(0..8, "Every time"),
            Correction::new(26..30, "a lot"),
        ]
    );
}

#[test]
fn pipeline_keeps_negation_typo_fixes_from_spelling_corrector() {
    use futures::{TryStreamExt, executor::block_on, stream};
    use gram_core::{CorrectionPipeline, CorrectionStream, Corrector};

    struct NoGrammar;
    impl Corrector for NoGrammar {
        fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
            Box::pin(stream::empty())
        }
    }

    let pipeline = CorrectionPipeline::new(NoGrammar, SpellingCorrector::new());
    for (input, expected) in [
        ("I do nto agree with this.", "I do not agree with this."),
        ("I nver saw it.", "I never saw it."),
        ("I nevar saw it.", "I never saw it."),
        ("I neever saw it.", "I never saw it."),
        ("I niver saw it.", "I never saw it."),
        ("I couldent see it.", "I couldn't see it."),
        ("I shouldent do it.", "I shouldn't do it."),
        ("It wasent ready.", "It wasn't ready."),
        ("I came wihout a coat.", "I came without a coat."),
        ("A ghost hautns me.", "A ghost haunts me."),
        ("I dont know.", "I don't know."),
        ("noone came.", "no one came."),
    ] {
        let edits: Vec<_> = block_on(pipeline.correct(input).try_collect()).unwrap();
        let mut out = input.to_owned();
        for edit in edits.into_iter().rev() {
            out.replace_range(edit.range, &edit.replacement);
        }
        assert_eq!(out, expected, "input: {input:?}");
    }
}
