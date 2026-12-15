//! Which of a local model's edits gram applies on its own (#203). Every rule has a counterpart
//! that must still go through. All sentences are invented.

use std::collections::HashSet;

use gram_core::{Correction, HoldReason, diff_llm_corrections, hold_back_unwanted};

fn apply(original: &str, edits: &[Correction]) -> String {
    let mut text = original.to_owned();
    for edit in edits.iter().rev() {
        text.replace_range(edit.range.clone(), &edit.replacement);
    }
    text
}

/// Each case is the text, the model's answer and what gram writes.
fn check(cases: &[(&str, &str, &str)]) {
    for (original, model, expected) in cases {
        let edits = diff_llm_corrections(original, model, &HashSet::new())
            .unwrap_or_else(|error| panic!("{original:?} -> {model:?}: {error:?}"));
        // The diff must offer the edit, or the case would prove nothing about the rules.
        assert!(!edits.is_empty(), "{original:?} -> {model:?}");
        let changed = apply(original, &edits) != *expected;
        let sorted = hold_back_unwanted(original, edits.clone());
        assert_eq!(
            apply(original, &sorted.apply),
            *expected,
            "{original:?} -> {model:?}: {sorted:?}"
        );
        if !changed {
            assert_eq!(sorted.apply, edits, "{original:?} -> {model:?}");
            assert!(sorted.held_back.is_empty(), "{sorted:?}");
        }
    }
}

/// Nothing of the answer goes through.
fn holds(cases: &[(&str, &str)]) {
    let cases: Vec<_> = cases
        .iter()
        .map(|&(text, model)| (text, model, text))
        .collect();
    check(&cases);
}

/// The whole answer goes through.
fn applies(cases: &[(&str, &str)]) {
    let cases: Vec<_> = cases
        .iter()
        .map(|&(text, model)| (text, model, model))
        .collect();
    check(&cases);
}

#[test]
fn holds_back_punctuation() {
    holds(&[
        (
            "The oven is old but it still bakes well.",
            "The oven is old, but it still bakes well.",
        ),
        ("see you at the lake", "see you at the lake."),
        ("What a goal!!! Wow...", "What a goal! Wow."),
        (
            "We bought a second hand sofa.",
            "We bought a second-hand sofa.",
        ),
        ("We left - it rained.", "We left — it rained."),
        (
            "She called it a “win” today.",
            "She called it a \"win\" today.",
        ),
        ("He said go away now.", "He said \"go away\" now."),
        ("He said go away now.", "He said 'go away' now."),
        ("He said 'go away' now.", "He said go away now."),
        ("We met (yesterday) at noon.", "We met yesterday at noon."),
        // The same apostrophe in another style.
        ("I don’t mind.", "I don't mind."),
    ]);
}

#[test]
fn fixes_words_beside_and_inside_punctuation() {
    applies(&[
        // A missing or wrong apostrophe is a word fix.
        ("I dont mind the rain.", "I don't mind the rain."),
        ("The dog lost it's ball.", "The dog lost its ball."),
        ("My sisters car is red.", "My sister's car is red."),
        ("Both players shirts tore.", "Both players' shirts tore."),
        ("I don;t mind the rain.", "I don't mind the rain."),
        ("I don 't mind the rain.", "I don't mind the rain."),
        // A typing slip with spaces, and a joined or split word.
        ("Bring bread,milk and tea.", "Bring bread, milk and tea."),
        ("Wait , what was that?", "Wait, what was that?"),
        ("I like it alot.", "I like it a lot."),
        ("My second hand sofa.", "My secondhand sofa."),
        ("A co-lourful kite.", "A colourful kite."),
        ("A co-lorful kite.", "A colourful kite."),
    ]);
    // The word goes through, the punctuation in the same edit does not.
    check(&[
        (
            "We leave tommorow",
            "We leave tomorrow.",
            "We leave tomorrow",
        ),
        (
            "It rained so we stayed inn",
            "It rained, so we stayed in.",
            "It rained so we stayed in",
        ),
        (
            "buy milk eggs bred",
            "buy milk, eggs, bread.",
            "buy milk eggs bread",
        ),
        (
            "The \"teh car\" song played.",
            "The the car song played.",
            "The \"the car\" song played.",
        ),
        (
            "run `ls -l` in teh folder",
            "run `ls -l` in the folder.",
            "run `ls -l` in the folder",
        ),
        (
            "great job 🎉 see you tomorow",
            "great job! See you tomorrow",
            "great job 🎉 see you tomorrow",
        ),
    ]);
}

#[test]
fn fixes_a_word_whose_full_stop_or_quote_changes_too() {
    check(&[
        ("The kid has!", "The kids have.", "The kids have!"),
        (
            "The dog was. Yes we left",
            "The dogs were, yes we left",
            "The dogs were. Yes we left",
        ),
        ("See u!", "See you.", "See you!"),
        ("I am (ok) now.", "I am okay now.", "I am (okay) now."),
        (
            "He said 'teh car' crashed.",
            "He said the car crashed.",
            "He said 'the car' crashed.",
        ),
        (
            "He said 'dont go' now.",
            "He said don't go now.",
            "He said 'don't go' now.",
        ),
        // A quote that is closed has no say in the next sentence.
        (
            "She said 'go' earlier. The dogs toys broke.",
            "She said go earlier. The dogs' toys broke.",
            "She said 'go' earlier. The dogs' toys broke.",
        ),
        // The missing space is a slip, the mark is not.
        (
            "Wait!What happened?",
            "Wait. What happened?",
            "Wait! What happened?",
        ),
    ]);
}

#[test]
fn a_short_form_keeps_its_dots() {
    holds(&[
        ("We met at 5 p.m. yesterday.", "We met at 5 pm yesterday."),
        (
            "We need approx. ten people.",
            "We need approximately ten people.",
        ),
        ("Come w/ milk please.", "Come with milk please."),
        ("It broke b/c of the rain.", "It broke because of the rain."),
        ("We stay 'til noon.", "We stay until noon."),
    ]);
    applies(&[
        ("Bring fruit (ie apples).", "Bring fruit (i.e. apples)."),
        ("Bring fruit (ie. apples).", "Bring fruit (i.e. apples)."),
        ("We stay til noon.", "We stay until noon."),
    ]);
    check(&[(
        "Bring fruit (ie apples).",
        "Bring fruit (i.e., apples).",
        "Bring fruit (i.e. apples).",
    )]);
}

#[test]
fn a_held_back_full_stop_leaves_no_capital_behind() {
    holds(&[
        ("all good thanks", "all good. Thanks"),
        ("It was dark. But warm.", "It was dark, but warm."),
        ("We left. It rained.", "We left because it rained."),
        // `she` needs the full stop that gram leaves out.
        (
            "Call my sister, who knows the code.",
            "Call my sister. She knows the code.",
        ),
        // A capital that takes more than one letter back.
        ("hava güzel iş var", "hava güzel. İş var"),
        ("hava güzel ısparta", "hava güzel. Isparta"),
    ]);
    check(&[
        (
            "its late we shoud go",
            "It's late. We should go",
            "It's late we should go",
        ),
        (
            "it broke hte car is gone",
            "it broke. The car is gone",
            "it broke the car is gone",
        ),
        // These have a capital wherever they stand, and a comma never asks for one.
        ("it broke i think", "it broke. I think", "it broke I think"),
        (
            "we left nasa called us",
            "we left. NASA called us",
            "we left NASA called us",
        ),
        (
            "we met anna there",
            "we met, Anna there",
            "we met Anna there",
        ),
        // The writer's own full stop or a new line asks for it too.
        (
            "It broke! send help",
            "It broke. Send help",
            "It broke! Send help",
        ),
        ("- milk\n- eggs", "- Milk.\n- Eggs.", "- Milk\n- Eggs"),
    ]);
}

#[test]
fn an_added_or_dropped_word_stays_with_its_punctuation() {
    holds(&[
        ("we met John yesterday", "we met. Then John yesterday"),
        ("it broke, send help", "it broke. Please send help"),
        ("it broke send help", "it broke. Please send help"),
        ("it rained, we left", "it rained and we left"),
        ("It was, um, nice.", "It was nice."),
        ("tea & cakes", "tea and cakes"),
        // Half of these would turn the meaning around, or lose a word.
        ("We can not, go there now.", "We can't go there now."),
        ("We can't go there now.", "We can. Not go there now."),
        (
            "we will call not it rained a lot",
            "we will not call. It rained a lot",
        ),
        (
            "He is also tall and strong.",
            "He is tall, also, and strong.",
        ),
    ]);
    applies(&[
        ("it rained, we left", "it rained, so we left"),
        ("We can not go there now.", "We can't go there now."),
        (
            "We went to lake yesterday.",
            "We went to the lake yesterday.",
        ),
    ]);
    // The word beside it can still get its apostrophe.
    check(&[(
        "i cant, i have too much work",
        "I can't because I have too much work",
        "I can't, I have too much work",
    )]);
    // A comma in front of the word is the only mark that can be left out on its own.
    check(&[(
        "it rained we left",
        "it rained, so we left",
        "it rained so we left",
    )]);
}

#[test]
fn keeps_a_casual_word_the_writer_chose() {
    holds(&[
        (
            "We're gonna paint the fence.",
            "We're going to paint the fence.",
        ),
        ("You gotta try the soup.", "You have to try the soup."),
        ("The film was kinda long.", "The film was rather long."),
        // `I'm` came with `worried`.
        (
            "I kinda worry about losing my keys.",
            "I'm a little worried about losing my keys.",
        ),
    ]);
    check(&[(
        "i dont wanna recieve the prize",
        "I don't want to receive the prize.",
        "I don't wanna receive the prize",
    )]);
    // A misspelled casual word, and the standard words themselves.
    applies(&[
        ("We're gona paint it.", "We're gonna paint it."),
        ("yall are great", "y'all are great"),
        ("We're gong to paint it.", "We're going to paint it."),
    ]);
}

#[test]
fn works_on_other_languages() {
    holds(&[
        ("Ich glaube dass es regnet.", "Ich glaube, dass es regnet."),
        ("你好世界我很好", "你好，世界我很好"),
    ]);
    check(&[
        (
            "hola como estas amigo",
            "Hola, ¿cómo estás, amigo?",
            "Hola cómo estás amigo",
        ),
        ("कया हाल है", "क्या हाल है।", "क्या हाल है"),
        (
            "می خواهم بروم",
            "می\u{200c}خواهم بروم.",
            "می\u{200c}خواهم بروم",
        ),
        ("привет как дила", "Привет, как дела?", "Привет как дела"),
    ]);
}

#[test]
fn counts_each_held_back_edit_with_its_reason() {
    use HoldReason::{CasualWord, Punctuation};
    let held = |text: &str, model: &str| -> Vec<_> {
        let edits = diff_llm_corrections(text, model, &HashSet::new()).unwrap();
        let held = hold_back_unwanted(text, edits).held_back.into_iter();
        held.map(|(reason, edit)| (reason, edit.replacement))
            .collect()
    };
    assert_eq!(
        held(
            "we're gonna leave, its late",
            "We're going to leave. It's late."
        ),
        [
            (CasualWord, "going to".to_owned()),
            (Punctuation, ". ".to_owned()),
            (Punctuation, ".".to_owned()),
        ]
    );
    // Also a comma that is left out of an edit which goes through.
    assert_eq!(
        held("it rained we left", "it rained, so we left"),
        [(Punctuation, ",".to_owned())]
    );
    assert_eq!(hold_back_unwanted("fine", Vec::new()), Default::default());
}

#[test]
fn never_assembles_a_link_from_the_parts_it_keeps() {
    let text = "Open the shop . comm page now please today.";
    let edits = diff_llm_corrections(
        text,
        "Open the shop, com page now please today.",
        &HashSet::new(),
    )
    .unwrap();
    let written = apply(text, &hold_back_unwanted(text, edits).apply);
    assert!(!written.contains("shop.com"), "{written:?}");
}

#[test]
fn a_clause_rewrite_stays_with_its_sentence_break() {
    holds(&[(
        "Call my sister, who knows the code.",
        "Call my sister. She'll know the code.",
    )]);
    check(&[(
        "Call my sister, who knows teh code.",
        "Call my sister. She'll know the code.",
        "Call my sister, who knows the code.",
    )]);
    applies(&[(
        "Call my sister, who know the code.",
        "Call my sister, who knows the code.",
    )]);
}

#[test]
fn a_casual_rewrite_stays_with_the_word_form_it_needs() {
    holds(&[(
        "We gotta finish this report soon.",
        "We should've finished this report soon.",
    )]);
    check(&[(
        "We gotta finish this reprot soon.",
        "We should've finished this report soon.",
        "We gotta finish this report soon.",
    )]);
    applies(&[(
        "We gotta finsih this report soon.",
        "We gotta finish this report soon.",
    )]);
}

#[test]
fn a_possessive_fix_cannot_take_a_closing_quote() {
    holds(&[(
        "She said ('go') earlier. The dogs' toys broke.",
        "She said ('go) earlier. The dogs' toys broke.",
    )]);
    check(&[(
        "She said ('go') earlier. The dogs toys broke.",
        "She said ('go) earlier. The dogs' toys broke.",
        "She said ('go') earlier. The dogs' toys broke.",
    )]);
    applies(&[(
        "She said ('go') earlier. The dogs toys broke.",
        "She said ('go') earlier. The dogs' toys broke.",
    )]);
}
