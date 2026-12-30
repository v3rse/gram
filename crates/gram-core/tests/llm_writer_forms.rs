//! LLM Corrections leave right-as-written forms alone and still make the fixes around them.

use std::{collections::HashSet, pin::pin};

use futures::{FutureExt, channel::mpsc};
use gram_core::testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter};
use gram_core::{Command, Core, SurfaceState, Trigger, diff_llm_corrections};

/// The text after gram applies what the guards let through.
fn corrected(original: &str, model: &str) -> String {
    let edits = diff_llm_corrections(original, model, &HashSet::new())
        .unwrap_or_else(|error| panic!("{original:?} -> {model:?}: {error:?}"));
    let mut text = original.to_owned();
    for edit in edits.iter().rev() {
        text.replace_range(edit.range.clone(), &edit.replacement);
    }
    text
}

#[track_caller]
fn unchanged(cases: &[(&str, &str)]) {
    for (original, model) in cases {
        assert_eq!(corrected(original, model), *original, "model: {model:?}");
    }
}

#[track_caller]
fn accepted(cases: &[(&str, &str)]) {
    for (original, model) in cases {
        assert_eq!(corrected(original, model), *model, "from {original:?}");
    }
}

#[track_caller]
fn becomes(cases: &[(&str, &str, &str)]) {
    for (original, model, expected) in cases {
        assert_eq!(corrected(original, model), *expected, "model: {model:?}");
    }
}

#[test]
fn repeat_fix_keeps_contractions_and_accepts_neighboring_corrections() {
    unchanged(&[
        (
            "I know they're working where they are staying.",
            "I know they are working where they are staying.",
        ),
        (
            "I’ve been thinking about Christmas all day.",
            "I have been thinking about Christmas all day.",
        ),
        (
            "We're ready and you're here.",
            "We are ready and you are here.",
        ),
        (
            "I don't think they’ll come.",
            "I do not think they will come.",
        ),
        (
            "I can’t come but she’s ready.",
            "I cannot come but she is ready.",
        ),
    ]);
    becomes(&[
        (
            "i’ve been thinging about christmas.",
            "I have been thinking about Christmas.",
            "I’ve been thinking about Christmas.",
        ),
        (
            "I think they're workin here.",
            "I think they are working here.",
            "I think they're working here.",
        ),
    ]);
    accepted(&[
        ("I know their working here.", "I know they're working here."),
        ("I think they're car is here.", "I think their car is here."),
        ("I think they’re lost.", "I think they were lost."),
        ("I wonder where they're.", "I wonder where they are."),
    ]);
}

#[test]
fn keeps_us_and_british_spelling_in_both_directions() {
    let pairs = [
        ("the colour of the door", "the color of the door"),
        (
            "our neighbour's garden is lovely",
            "our neighbor's garden is lovely",
        ),
        (
            "our neighbour’s garden is lovely",
            "our neighbor’s garden is lovely",
        ),
        ("we organised the files", "we organized the files"),
        (
            "the organisation's rules are clear",
            "the organization's rules are clear",
        ),
        ("please analyse the logs", "please analyze the logs"),
        ("she travelled to the centre", "she traveled to the center"),
        ("the meeting was cancelled", "the meeting was canceled"),
        ("a grey, colour-coded list", "a gray, color-coded list"),
        ("the theatre programme is out", "the theater program is out"),
        ("he learnt it whilst there", "he learned it while there"),
        ("we will fulfil the order", "we will fulfill the order"),
        ("the paediatrician called", "the pediatrician called"),
        ("discoloured paint", "discolored paint"),
    ];
    for (british, american) in pairs {
        unchanged(&[(british, american), (american, british)]);
    }
}

#[test]
fn keeps_the_spelling_but_takes_the_rest_of_the_fix() {
    becomes(&[
        (
            "these colour are nice",
            "these colors are nice",
            "these colours are nice",
        ),
        (
            "they have organise the files",
            "they have organized the files",
            "they have organised the files",
        ),
        (
            "colour is teh main thing.",
            "Color is the main thing.",
            "Colour is the main thing.",
        ),
        (
            "i recieved the colour chart",
            "I received the color chart.",
            "I received the colour chart.",
        ),
        (
            "i apologise for teh delay",
            "I apologize for the delay.",
            "I apologise for the delay.",
        ),
    ]);
}

#[test]
fn still_fixes_typos_that_look_like_a_spelling_variant() {
    accepted(&[
        ("a humourous story", "a humorous story"),
        (
            "a glamourous and vigourous show",
            "a glamorous and vigorous show",
        ),
        ("it was a surprize party", "it was a surprise party"),
        ("please liaize with them", "please liaise with them"),
        ("please advize me", "please advise me"),
        ("won the first prise", "won the first prize"),
        ("we collabourate on it", "we collaborate on it"),
        ("in the labouratory", "in the laboratory"),
        ("the fulfiled order", "the fulfilled order"),
        ("it has occured again", "it has occurred again"),
        ("the perimetre fence", "the perimeter fence"),
        ("wait four me", "wait for me"),
        ("it is or house", "it is our house"),
        ("the colur is nice", "the colour is nice"),
        ("in the summor", "in the summer"),
    ]);
}

#[test]
fn keeps_agreement_with_a_collective_noun_in_both_directions() {
    let pairs = [
        ("The team are ready.", "The team is ready."),
        ("The team are playing well.", "The team is playing well."),
        ("The committee have agreed.", "The committee has agreed."),
        ("The staff were late.", "The staff was late."),
        ("My family don't eat meat.", "My family doesn't eat meat."),
        (
            "We think the council want change.",
            "We think the council wants change.",
        ),
        ("The team still are waiting.", "The team still is waiting."),
        (
            "The team of engineers are here.",
            "The team of engineers is here.",
        ),
        (
            "The crew who were here left.",
            "The crew who was here left.",
        ),
        (
            "The band, however, are late.",
            "The band, however, is late.",
        ),
        ("Are the team ready?", "Is the team ready?"),
        (
            "The company are proud of their work.",
            "The company is proud of its work.",
        ),
        (
            "The team are tired and are going home.",
            "The team is tired and is going home.",
        ),
    ];
    for (plural, singular) in pairs {
        unchanged(&[(plural, singular), (singular, plural)]);
    }
    unchanged(&[
        (
            "We won and the team are happy.",
            "We won and the team is happy.",
        ),
        ("Most of the team are here.", "Most of the team is here."),
        ("How do the team feel?", "How does the team feel?"),
        ("The team said they are late.", "The team said it is late."),
        ("The team don't know.", "The team does not know."),
        // A contraction may not swallow the `not` while the verb stays.
        ("The team are not ready.", "The team isn't ready."),
        ("The team isn't ready.", "The team are not ready."),
        ("The team do not know.", "The team doesn't know."),
        ("The team are not.", "The team isn't."),
        (
            "The team are, in fact, not ready.",
            "The team isn't, in fact, ready.",
        ),
        (
            "The team are still not ready.",
            "The team isn't still ready.",
        ),
        (
            "The team do still not care.",
            "The team doesn't still care.",
        ),
        (
            "The team don't still care.",
            "The team does still not care.",
        ),
        (
            "Are the team not ready for the long trip on Saturday?",
            "Isn't the team ready for the long trip on Saturday?",
        ),
        (
            "This morning the team are tired.",
            "This morning the team is tired.",
        ),
        (
            "Good to see the team are winning.",
            "Good to see the team is winning.",
        ),
        (
            "I said that yesterday the team were late.",
            "I said that yesterday the team was late.",
        ),
        (
            "The team are late and they are sorry.",
            "The team is late and it is sorry.",
        ),
        (
            "The team are fixing the bug in their code.",
            "The team is fixing the bug in its code.",
        ),
    ]);
}

#[test]
fn leaves_deferred_agreement_errors_uncorrected() {
    unchanged(&[
        (
            "The man who saw the team are kind.",
            "The man who saw the team is kind.",
        ),
        ("Are this team ready?", "Is this team ready?"),
    ]);
}

#[test]
fn group_and_person_names_get_no_collective_agreement_protection() {
    accepted(&[(
        "Arsenal are playing and Maya are watching.",
        "Arsenal is playing and Maya is watching.",
    )]);
}

#[test]
fn still_fixes_agreement_that_a_collective_noun_does_not_excuse() {
    accepted(&[
        ("We was waiting.", "We were waiting."),
        ("The teams is ready.", "The teams are ready."),
        ("The team members is ready.", "The team members are ready."),
        (
            "The members of the team is ready.",
            "The members of the team are ready.",
        ),
        (
            "The people on our team is kind.",
            "The people on our team are kind.",
        ),
        (
            "The man in the band are tall.",
            "The man in the band is tall.",
        ),
        (
            "The manager and the team is here.",
            "The manager and the team are here.",
        ),
        ("Each team are ready.", "Each team is ready."),
        (
            "The police is here with the team.",
            "The police are here with the team.",
        ),
        (
            "The team left. The car are outside.",
            "The team left. The car is outside.",
        ),
        (
            "The team are late and the car are parked.",
            "The team are late and the car is parked.",
        ),
        (
            "The team in Accra think the plan are good.",
            "The team in Accra think the plan is good.",
        ),
        ("The team member are here.", "The team members are here."),
        ("Are the team leader ready?", "Is the team leader ready?"),
        ("Do he like the team?", "Does he like the team?"),
        (
            "The man who runs the team are late.",
            "The man who runs the team is late.",
        ),
        (
            "The man leading the team are kind.",
            "The man leading the team is kind.",
        ),
        (
            "Everyone who really likes the band are happy.",
            "Everyone who really likes the band is happy.",
        ),
        (
            "The coach and the team lost its way.",
            "The coach and the team lost their way.",
        ),
        (
            "The dogs chasing the team lost its way.",
            "The dogs chasing the team lost their way.",
        ),
        (
            "The company sold a phone and their battery died.",
            "The company sold a phone and its battery died.",
        ),
        ("The team lost it's lead.", "The team lost its lead."),
        ("The team have went home.", "The team have gone home."),
        (
            "A couple of people is here.",
            "A couple of people are here.",
        ),
    ]);
}

#[test]
fn keeps_fixes_next_to_a_guarded_verb() {
    becomes(&[
        (
            "The team is late and they has arrived.",
            "The team are late and they have arrived.",
            "The team is late and they have arrived.",
        ),
        (
            "The team are late and the player who are injured came.",
            "The team is late and the player who is injured came.",
            "The team are late and the player who is injured came.",
        ),
        (
            "Teh team are definately ready.",
            "The team is definitely ready.",
            "The team are definitely ready.",
        ),
        (
            "The staff is their to help",
            "The staff are there to help.",
            "The staff is there to help.",
        ),
        // The model also dropped or added a word next to the guarded one.
        (
            "The team are is ready with the the colour chart.",
            "The team is ready with the color chart.",
            "The team is ready with the colour chart.",
        ),
        (
            "We like big the colour.",
            "We like the color.",
            "We like the colour.",
        ),
    ]);
}

#[test]
fn keeps_a_word_repeated_on_purpose() {
    unchanged(&[
        ("That that is true.", "That is true."),
        ("I know that that is true.", "I know that is true."),
        ("He had had enough.", "He had enough."),
        ("It was very very good.", "It was very good."),
        ("It was very, very good.", "It was very good."),
        (
            "No no no, please stop doing that.",
            "No no, please stop doing that.",
        ),
        ("What it is is a bug.", "What it is a bug."),
        ("I said haha haha to Ama.", "I said Haha to Ama."),
    ]);
    becomes(&[
        (
            "It was very, very intresting.",
            "It was very interesting.",
            "It was very, very interesting.",
        ),
        (
            "I know that that is definately true.",
            "I know that is definitely true.",
            "I know that that is definitely true.",
        ),
        (
            "It was very very intresting.",
            "It was very interesting.",
            "It was very very interesting.",
        ),
        (
            "that that is true helps us.",
            "That is true helps us.",
            "That that is true helps us.",
        ),
    ]);
}

#[test]
fn never_mixes_a_repeat_with_the_word_that_replaced_it() {
    accepted(&[
        ("I know that that is true.", "I know it is true."),
        ("I had had enough of it.", "I got enough of it."),
        ("It was very very good.", "It was really good."),
    ]);
}

#[test]
fn still_removes_a_word_typed_twice_by_accident() {
    accepted(&[
        ("We went to the the shop.", "We went to the shop."),
        ("Send it to to me.", "Send it to me."),
        ("The the plan works.", "The plan works."),
        ("It is is broken.", "It is broken."),
        ("The meeting meeting is at noon.", "The meeting is at noon."),
        ("I said that. That is all.", "I said that. This is all."),
    ]);
}

#[test]
fn keeps_chat_casing() {
    unchanged(&[
        ("lol", "Lol"),
        ("lol that was fun", "Lol that was fun"),
        ("haha yeah i know", "Haha yeah I know"),
        ("The build passed. lol", "The build passed. Lol"),
        ("I think that is ok", "I think that is OK"),
    ]);
    becomes(&[
        ("ok cool", "OK, cool,", "ok, cool,"),
        (
            "lol im definately late",
            "Lol, I'm definitely late.",
            "lol, i'm definitely late.",
        ),
        // Only the chat line keeps its casing.
        (
            "omg nice\nwe shipped it today",
            "Omg nice\nWe shipped it today",
            "omg nice\nWe shipped it today",
        ),
    ]);
}

#[test]
fn still_capitalizes_text_that_is_not_chat() {
    accepted(&[
        ("i think we should go.", "I think we should go."),
        ("hi can we meet tommorow", "Hi! Can we meet tomorrow?"),
        // `ok` inside a longer word is not a chat word.
        ("the token is stale.", "The token is stale."),
        ("Lol. i agree.", "Lol. I agree."),
    ]);
}

#[test]
fn still_rejects_an_answer_that_is_not_a_correction() {
    for (original, model) in [
        ("The team are ready.", "Corrected: The team is ready."),
        ("lol that that was fun", "Sure! That was fun."),
        ("", "The team is ready."),
    ] {
        let edits = diff_llm_corrections(original, model, &HashSet::new()).unwrap_or_default();
        assert!(edits.is_empty(), "{original:?} -> {model:?}: {edits:?}");
    }
}

/// Fix `original` with the model's answer and return the field and the last surface.
fn run_fix(original: &str, model: &str) -> (FakePlatformAdapter, Option<SurfaceState>) {
    let adapter = FakePlatformAdapter::new(FakeField::new(original));
    let edits = diff_llm_corrections(original, model, &HashSet::new()).unwrap();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new(edits),
        FakeClock::default(),
    );
    let mut surfaces = Vec::new();
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    assert!(
        pin!(core.run(inbox, |surface| surfaces.push(surface)))
            .now_or_never()
            .is_none()
    );
    (adapter, surfaces.pop())
}

#[test]
fn fix_applies_only_the_real_fix_and_undo_restores_the_text() {
    let original = "Teh team are happy with the colour.";
    let (adapter, surface) = run_fix(original, "The team is happy with the color.");
    assert!(
        matches!(surface, Some(SurfaceState::Applied { .. })),
        "{surface:?}"
    );
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("The team are happy with the colour.")
    );
    adapter.undo_last_replace();
    assert_eq!(adapter.field_text().as_deref(), Some(original));
}

#[test]
fn fix_writes_nothing_when_the_model_only_changed_the_writers_forms() {
    let original = "The team are sure that that colour is ok.";
    let model = "The team is sure that color is OK.";
    assert_eq!(corrected(original, model), original);
    let (adapter, surface) = run_fix(original, model);
    assert!(
        !matches!(surface, Some(SurfaceState::Applied { .. })),
        "{surface:?}"
    );
    assert_eq!(adapter.field_text().as_deref(), Some(original));
}
