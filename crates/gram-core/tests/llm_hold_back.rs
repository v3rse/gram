//! Which of a local model's edits gram applies on its own (#197). Every rule has a counterpart
//! that must still go through. All sentences are invented.

use std::collections::HashSet;

use gram_core::{
    Correction, HoldReason::*, SortedCorrections, diff_llm_corrections, hold_back_unwanted,
};

fn sort(original: &str, model: &str) -> SortedCorrections {
    let edits = diff_llm_corrections(original, model, &HashSet::new())
        .unwrap_or_else(|error| panic!("{original:?} -> {model:?}: {error:?}"));
    hold_back_unwanted(original, edits)
}

fn apply(original: &str, edits: &[Correction]) -> String {
    let mut text = original.to_owned();
    for edit in edits.iter().rev() {
        text.replace_range(edit.range.clone(), &edit.replacement);
    }
    text
}

/// Checks the text that gram writes, and why the rest was held back.
fn becomes(original: &str, model: &str, expected: &str, reasons: &[gram_core::HoldReason]) {
    let sorted = sort(original, model);
    assert_eq!(
        apply(original, &sorted.apply),
        expected,
        "{original:?} -> {model:?}: {sorted:?}"
    );
    let held: Vec<_> = sorted.held_back.iter().map(|(reason, _)| *reason).collect();
    assert_eq!(held, reasons, "{original:?} -> {model:?}: {sorted:?}");
}

/// The whole answer goes through.
fn applies(original: &str, model: &str) {
    becomes(original, model, model, &[]);
}

/// Nothing in the answer goes through.
fn holds(original: &str, model: &str, reasons: &[gram_core::HoldReason]) {
    becomes(original, model, original, reasons);
}

#[test]
fn holds_back_an_edit_of_punctuation_alone() {
    holds(
        "The oven is old but it still bakes well.",
        "The oven is old, but it still bakes well.",
        &[Punctuation],
    );
    holds(
        "see you at the lake",
        "see you at the lake.",
        &[Punctuation],
    );
    holds(
        "What a goal!!! Wow...",
        "What a goal! Wow.",
        &[Punctuation, Punctuation],
    );
    holds(
        "We bought a second hand sofa.",
        "We bought a second-hand sofa.",
        &[Punctuation],
    );
    holds(
        "She called it a \u{201c}win\u{201d} today.",
        "She called it a \"win\" today.",
        &[Punctuation, Punctuation],
    );
    // The same apostrophe in another style.
    holds("I don\u{2019}t mind.", "I don't mind.", &[Punctuation]);
}

#[test]
fn still_fixes_words_beside_and_inside_punctuation() {
    // A missing or wrong apostrophe is a word fix.
    applies("I dont mind the rain.", "I don't mind the rain.");
    applies("The dog lost it's ball.", "The dog lost its ball.");
    applies("My sisters car is red.", "My sister's car is red.");
    applies("Both players shirts tore.", "Both players' shirts tore.");
    // A typing slip with spaces, and a joined or split word.
    applies("Bring bread,milk and tea.", "Bring bread, milk and tea.");
    applies("I like it alot.", "I like it a lot.");
    applies("A co-lourful kite.", "A colourful kite.");
    applies("A co-lorful kite.", "A colourful kite.");
    applies("Bring fruit (ie apples).", "Bring fruit (i.e. apples).");
    // The word goes through, the punctuation in the same edit does not.
    becomes(
        "We leave tommorow",
        "We leave tomorrow.",
        "We leave tomorrow",
        &[Punctuation],
    );
    becomes(
        "It rained so we stayed inn",
        "It rained, so we stayed in.",
        "It rained so we stayed in",
        &[Punctuation, Punctuation],
    );
}

#[test]
fn a_held_back_full_stop_leaves_no_capital_behind() {
    holds("all good thanks", "all good. Thanks", &[Punctuation]);
    becomes(
        "its late we shoud go",
        "It's late. We should go",
        "It's late we should go",
        &[Punctuation],
    );
    holds(
        "It was dark. But warm.",
        "It was dark, but warm.",
        &[Punctuation],
    );
    becomes(
        "it broke send help",
        "it broke. Please send help",
        "it broke please send help",
        &[Punctuation],
    );
    // `I` is always a capital, and a comma never asks for one.
    becomes(
        "it broke i think",
        "it broke. I think",
        "it broke I think",
        &[Punctuation],
    );
    becomes(
        "we met anna there",
        "we met, Anna there",
        "we met Anna there",
        &[Punctuation],
    );
}

#[test]
fn keeps_a_casual_word_the_writer_chose() {
    holds(
        "We're gonna paint the fence.",
        "We're going to paint the fence.",
        &[CasualWord],
    );
    holds(
        "You gotta try the soup.",
        "You have to try the soup.",
        &[CasualWord],
    );
    holds(
        "The film was kinda long.",
        "The film was rather long.",
        &[CasualWord],
    );
    becomes(
        "She gonna recieve the prize.",
        "She going to receive the prize.",
        "She gonna receive the prize.",
        &[CasualWord],
    );
    // A misspelled casual word, and the standard words themselves.
    applies("We're gona paint it.", "We're gonna paint it.");
    applies("We're gong to paint it.", "We're going to paint it.");
}

#[test]
fn keeps_a_word_that_says_something() {
    holds(
        "Are you lads ready for lunch?",
        "Are you ready for lunch?",
        &[DroppedWord],
    );
    holds(
        "We finally honestly won the cup.",
        "We finally won the cup.",
        &[DroppedWord],
    );
    holds(
        "honestly we should have won that match",
        "We should have won that match",
        &[DroppedWord],
    );
    // A word typed twice, and a grammar word too many.
    applies("The kettle kettle is on.", "The kettle is on.");
    applies("Close the the door.", "Close the door.");
    applies("We discussed about the plan.", "We discussed the plan.");
    applies("He did went home.", "He went home.");
}

#[test]
fn keeps_a_moved_word_in_one_place() {
    applies(
        "The crew yesterday repaired the old boat and then painted the long deck.",
        "The crew repaired the old boat yesterday and then painted the long deck.",
    );
    // `cats` did not move: the first one only gets its capital.
    becomes(
        "cats sleep all day and dogs bark all night here",
        "Cats sleep all day and cats bark all night here",
        "Cats sleep all day and dogs bark all night here",
        &[OtherWord],
    );
}

#[test]
fn keeps_a_word_the_model_replaced_with_an_unrelated_one() {
    holds(
        "The soup was awful tonight.",
        "The soup was terrible tonight.",
        &[OtherWord],
    );
    becomes(
        "The soup was awful tonihgt.",
        "The soup was terrible tonight.",
        "The soup was awful tonight.",
        &[OtherWord],
    );
    // Typos, word forms, irregular verbs and small words that people mix up.
    for (original, model) in [
        ("A definately good plan.", "A definitely good plan."),
        ("The childs are asleep.", "The children are asleep."),
        ("He buyed a lamp.", "He bought a lamp."),
        ("I seen him at noon.", "I saw him at noon."),
        ("She has went home.", "She has gone home."),
        ("They was late.", "They were late."),
        ("I could of helped.", "I could have helped."),
        ("Then me and him left.", "Then I and he left."),
        ("We arrived to the station.", "We arrived at the station."),
        ("The man which called.", "The man who called."),
        ("It is a best option.", "It is the best option."),
    ] {
        applies(original, model);
    }
}

#[test]
fn holds_back_the_grammar_that_belongs_to_a_held_back_word() {
    holds(
        "It was a nice idea.",
        "It was an excellent idea.",
        &[OtherWord, OtherWord],
    );
    holds(
        "The kids are asleep.",
        "The baby is asleep.",
        &[OtherWord, OtherWord],
    );
    // Without a held-back word beside it, the article is a fix.
    applies("It was a excellent idea.", "It was an excellent idea.");
}

#[test]
fn never_adds_or_drops_a_negation_that_the_model_did_not() {
    let count = |text: &str| {
        let text = text.to_lowercase();
        text.split(|c: char| !c.is_alphanumeric() && c != '\'')
            .filter(|word| {
                word.ends_with("n't")
                    || matches!(
                        *word,
                        "not" | "no" | "never" | "nothing" | "without" | "cannot" | "dont" | "cant"
                    )
            })
            .count()
    };
    for (original, model) in [
        ("It is not ready yet.", "It isn't ready yet."),
        ("Are the plates not clean?", "Aren't the plates clean?"),
        ("Aren't the plates clean?", "Are the plates not clean?"),
        ("I dont want nothing.", "I don't want anything."),
        ("We can not park here.", "We cannot park here."),
        ("He left with out a coat.", "He left without a coat."),
        ("She never did not call.", "She never called."),
        ("It was bad.", "It was not good."),
        ("It was not good.", "It was bad."),
        ("I will call, not write.", "I will not call, I will write."),
        ("No we should wait.", "No, we should wait."),
    ] {
        let Ok(edits) = diff_llm_corrections(original, model, &HashSet::new()) else {
            continue;
        };
        let full = apply(original, &edits);
        let sorted = hold_back_unwanted(original, edits);
        let applied = apply(original, &sorted.apply);
        assert_eq!(count(&applied), count(&full), "{original:?} -> {applied:?}");
    }
}

#[test]
fn works_on_other_languages() {
    holds(
        "Ich glaube dass es regnet.",
        "Ich glaube, dass es regnet.",
        &[Punctuation],
    );
    applies("Wir haben den Zug verpaßßt.", "Wir haben den Zug verpasst.");
    becomes(
        "Das alte Haus ist schöön.",
        "Das Haus ist schön.",
        "Das alte Haus ist schön.",
        &[DroppedWord],
    );
}

#[test]
fn never_assembles_a_link_from_the_parts_it_keeps() {
    let sorted = sort(
        "Open the shop . comm page now please today.",
        "Open the shop, com page now please today.",
    );
    let text = apply("Open the shop . comm page now please today.", &sorted.apply);
    assert!(!text.contains("shop.com"), "{text:?}");
}

#[test]
fn leaves_an_answer_without_unwanted_edits_as_it_is() {
    let original = "Teh people jumps eveytime their working";
    let model = "The people jump every time they're working";
    let edits = diff_llm_corrections(original, model, &HashSet::new()).unwrap();
    let sorted = hold_back_unwanted(original, edits.clone());
    assert_eq!(sorted.apply, edits);
    assert!(sorted.held_back.is_empty());
    assert_eq!(
        hold_back_unwanted(original, Vec::new()),
        SortedCorrections::default()
    );
}
