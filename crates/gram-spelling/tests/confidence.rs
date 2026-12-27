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
        ("evetime", "every time"),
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
fn joined_words_respect_case_context_and_protected_text() {
    use gram_core::CorrectionPipeline;

    let pipeline = CorrectionPipeline::spelling_only(SpellingCorrector::new());
    let edits = |text: &str| block_on(pipeline.correct(text).try_collect::<Vec<_>>()).unwrap();
    for text in [
        "Evetime it rains, we stay inside.",
        "Evetime I see them, I wave.",
        "Evetime this happens, I wave.",
        "Evetime we're here, I wave.",
        "Evetime they call, we listen.",
        "Evetime she sings, they cheer.",
    ] {
        assert_eq!(edits(text), [Correction::new(0..7, "Every time")], "{text}");
    }
    assert_eq!(
        edits("We wave evetime we meet."),
        [Correction::new(8..15, "every time")]
    );
    for text in [
        "We wave every time we meet.",
        "We use Evetime and EveTime.",
        "EVETIME",
        "Evetime Studio opens today.",
        "Evetime plans to expand.",
        "Evetime it is.",
        "Evetime",
        "Call parser::evetime and evetime::parse.",
        "See ::evetime and evetime::<usize>().",
        "Message @jane.teh and @jane.evetime for details.",
        "We use 2evetime.",
        "We check evetime_id, evetime2 and evetime().",
        "See `evetime` and https://example.org/evetime.",
        "We use evetime-tag and test-evetime.",
        "See @evetime and #evetime.",
        "We work overtime every evening.",
        // One more missing letter must not turn the remaining fragment into a match.
        "We wave evetme we meet.",
    ] {
        assert!(edits(text).is_empty(), "{text}");
    }
    pipeline.dictionary().replace(["evetime".to_owned()]);
    assert!(edits("Evetime it rains, we stay inside.").is_empty());
    assert!(edits("We wave evetime we meet.").is_empty());
}

#[test]
fn repairs_joined_words_outside_the_phrase_list_without_overriding_single_words() {
    for (input, expected) in [
        ("meeitngnotes", "meeting notes"),
        ("dentistappontment", "dentist appointment"),
        ("creidtcard", "credit card"),
    ] {
        assert_eq!(replacement(input).as_deref(), Some(expected), "{input}");
    }
    for word in [
        "meetingnotes",
        "overtime",
        "befriend",
        "shortfall",
        "notebook",
    ] {
        assert!(corrections(word).is_empty(), "{word}");
    }
}

#[test]
fn evetime_preserves_names_after_titles_and_in_scheduling_notes() {
    use gram_core::CorrectionPipeline;

    let pipeline = CorrectionPipeline::spelling_only(SpellingCorrector::new());
    let edits = |text: &str| block_on(pipeline.correct(text).try_collect::<Vec<_>>()).unwrap();
    for text in [
        "I called Dr. Evetime this morning, and she answered.",
        "Ask Prof. Evetime what happened, please.",
        "Evetime this Friday, then Timebox next week.",
        "Infront we trust, as always.",
        "Evetime this fall, then Timebox next spring.",
        "Evetime this spring, we switch to the new tool.",
        "Meeitngnotes we use for agendas, and Timebox we use for scheduling.",
        "Creidtcard we use for bills, I think.",
    ] {
        assert!(edits(text).is_empty(), "{text}");
    }
    let text = "We waited. Evetime this happens, I wave.";
    assert_eq!(edits(text), [Correction::new(11..18, "Every time")]);
}

#[test]
fn evetime_keeps_shell_variables_beside_ordinary_typos() {
    use gram_core::CorrectionPipeline;

    let pipeline = CorrectionPipeline::spelling_only(SpellingCorrector::new());
    let text = "Use ${evetime} and ${teh} in teh script.";
    let start = text.rfind("teh").unwrap();
    let edits = block_on(pipeline.correct(text).try_collect::<Vec<_>>()).unwrap();
    assert_eq!(edits, [Correction::new(start..start + 3, "the")]);
}

#[test]
fn built_in_spelling_alone_fixes_and_undoes_practice_sentence() {
    use std::time::Instant;

    use futures::future::{self, BoxFuture};
    use gram_core::{
        Clock, CorrectionPipeline, PRACTICE_FIXED, PRACTICE_TEXT, fix_text, platform::PlatformError,
    };

    struct TestClock;
    impl Clock for TestClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn sleep_until(&self, _: Instant) -> impl std::future::Future<Output = ()> + Send {
            future::pending()
        }
        fn notify_at(&self, _: Instant) -> BoxFuture<'static, ()> {
            Box::pin(future::pending())
        }
    }

    let pipeline = CorrectionPipeline::spelling_only(SpellingCorrector::new());
    assert!(!pipeline.is_available());

    let fixed = block_on(fix_text(&pipeline, &TestClock, PRACTICE_TEXT))
        .unwrap()
        .expect("spelling alone must fix the practice sentence");
    assert_eq!(fixed.text, PRACTICE_FIXED);
    assert_eq!(fixed.changes.len(), 2);
    assert_eq!(fixed.changes[0].before, "teh");
    assert_eq!(fixed.changes[0].after, "the");
    assert_eq!(fixed.changes[1].before, "runing");
    assert_eq!(fixed.changes[1].after, "running");

    assert_eq!(fixed.undo.apply(&fixed.text), Ok(PRACTICE_TEXT.to_owned()));
    assert_eq!(
        fixed.undo.apply("Keep the dog running tomorrow."),
        Err(PlatformError::Changed)
    );
}
