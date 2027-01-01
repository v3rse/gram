//! Checking a passage with an LLM one sentence at a time.

use std::{collections::HashSet, sync::Arc};

use gram_core::{Correction, CorrectionError, Passage};

fn passage(text: &str, dictionary: &[&str]) -> Passage {
    let words: HashSet<String> = dictionary.iter().map(|word| (*word).to_owned()).collect();
    Passage::new(text.to_owned(), Arc::new(words))
}

fn apply(text: &str, mut edits: Vec<Correction>) -> String {
    edits.sort_by_key(|edit| edit.range.start);
    let mut out = text.to_owned();
    for edit in edits.into_iter().rev() {
        out.replace_range(edit.range, &edit.replacement);
    }
    out
}

/// Ask about every sentence. `model` gets what would be sent and answers it.
fn run(
    text: &str,
    dictionary: &[&str],
    mut model: impl FnMut(&str) -> String,
) -> (Vec<String>, Vec<Result<Vec<Correction>, CorrectionError>>) {
    let mut passage = passage(text, dictionary);
    let (mut sent, mut answers) = (Vec::new(), Vec::new());
    while let Some(request) = passage.next_request() {
        let output = model(&request.input);
        answers.push(passage.answer(&request, &output));
        sent.push(request.input);
    }
    (sent, answers)
}

fn fixed(text: &str, dictionary: &[&str], model: impl FnMut(&str) -> String) -> String {
    let (_, answers) = run(text, dictionary, model);
    apply(text, answers.into_iter().flat_map(Result::unwrap).collect())
}

#[test]
fn each_sentence_is_sent_after_the_two_corrected_ones_before_it() {
    let (sent, answers) = run(
        "I seen it yesterday. I buy some bread. It are good. We eats it.",
        &[],
        |input| {
            input
                .replace("seen", "saw")
                .replace("buy", "bought")
                .replace("It are", "It was")
                .replace("We eats", "We ate")
        },
    );
    assert_eq!(
        sent,
        [
            "I seen it yesterday.",
            "I saw it yesterday. I buy some bread.",
            "I saw it yesterday. I bought some bread. It are good.",
            "I bought some bread. It was good. We eats it.",
        ]
    );
    assert_eq!(
        answers,
        [
            Ok(vec![Correction::new(2..6, "saw")]),
            Ok(vec![Correction::new(23..26, "bought")]),
            Ok(vec![Correction::new(42..45, "was")]),
            Ok(vec![Correction::new(55..59, "ate")]),
        ]
    );
}

#[test]
fn a_change_to_the_context_is_not_a_correction() {
    // The model rewrites the sentence it was only shown.
    let text = "The old pump is loud. It dont stop at night.";
    let mut asked = 0;
    let out = fixed(text, &[], |input| {
        asked += 1;
        if asked == 1 {
            input.to_owned()
        } else {
            "The old pumps are loud. It doesn't stop at night.".to_owned()
        }
    });
    assert_eq!(out, "The old pump is loud. It doesn't stop at night.");
}

#[test]
fn a_failed_sentence_leaves_the_others_and_is_context_as_written() {
    let text = "We was early today. He dont mind it. They was late again.";
    let (sent, answers) = run(text, &[], |input| {
        if input.ends_with("mind it.") {
            return "I'm sorry, I cannot help with that request at all.".to_owned();
        }
        input
            .replace("We was", "We were")
            .replace("They was", "They were")
    });
    assert_eq!(answers[1], Err(CorrectionError::InvalidOutput));
    assert_eq!(
        sent[2],
        "We were early today. He dont mind it. They was late again."
    );
    let edits = answers
        .into_iter()
        .filter_map(Result::ok)
        .flatten()
        .collect();
    assert_eq!(
        apply(text, edits),
        "We were early today. He dont mind it. They were late again."
    );
}

#[test]
fn protected_text_across_a_sentence_border_is_one_piece_and_stays() {
    for text in [
        "Run `stop teh server. Then strat it` before lunch today.",
        "```\nstop teh server.\nThen strat it.\n```\nIt dont work for me.",
        "Read [teh notes. They is short](https://example.com/teh) before lunch.",
        "Please **stop teh server. Then strat it** before lunch today.",
    ] {
        let out = fixed(text, &[], |input| {
            input
                .replace("teh", "the")
                .replace("strat", "start")
                .replace("They is", "They are")
        });
        assert_eq!(out, text, "Protected text changed");
    }
    let (sent, _) = run(
        "Run `stop teh server. Then strat it` before lunch today.",
        &[],
        str::to_owned,
    );
    assert_eq!(sent.len(), 1);
}

#[test]
fn the_whole_passage_decides_what_is_protected() {
    // The chat line starts in the first sentence, so the last one keeps its lower case too.
    let text = "lol that was so fun. we left very late. i think so too";
    let out = fixed(text, &[], |input| input.replace("i think", "I think"));
    assert_eq!(out, text);

    let text = "We use Gramword at work. I opened gramword yesterday.";
    let out = fixed(text, &["gramword"], |input| {
        input.replace("gramword", "grammar word")
    });
    assert_eq!(out, text);
}

#[test]
fn context_that_is_too_long_is_not_sent_again() {
    let long = format!("We {}walked home.", "very ".repeat(150));
    let text = format!("{long} It dont rain now. We go out.");
    let (sent, _) = run(&text, &[], str::to_owned);
    assert_eq!(
        sent,
        [
            long.as_str(),
            "It dont rain now.",
            "It dont rain now. We go out."
        ]
    );
}

#[test]
fn text_without_words_is_not_sent() {
    let (sent, _) = run("2024\n\n---\n\n12.50", &[], str::to_owned);
    assert!(sent.is_empty(), "{sent:?}");
}

#[test]
fn abbreviations_lists_and_line_endings_keep_their_ranges() {
    let text = "Dr. Mensah are here at 9 a.m. today.\r\n\r\nPlan for today:\r\n1. Call teh plumber.\r\n2. Buy teh tap.\r\n";
    let out = fixed(text, &[], |input| {
        input.replace("teh", "the").replace("are here", "is here")
    });
    assert_eq!(
        out,
        text.replace("teh", "the").replace("are here", "is here")
    );
}

#[test]
fn first_fix_keeps_paragraph_corrections_across_editor_line_endings() {
    let first = "Teh peoples jumps evertime their workin were they are staying.";
    let fixed_first = "The people jump every time they're working where they are staying.";
    let second = "i’ve been thinging about christmas allday";
    let fixed_second = "I’ve been thinking about Christmas all day.";
    for gap in [
        "\n", "\r\n", "\r", "\u{85}", "\u{2029}", "\u{2028}", " \n\n", "\n\n",
    ] {
        let text = format!("{first}{gap}{second} ");
        let out = fixed(&text, &[], |input| {
            if input == first {
                fixed_first.to_owned()
            } else if input.replace("\r\n", "\n") == format!("{fixed_first}\n\n{second}") {
                format!("{fixed_first}\n\n{fixed_second}")
            } else {
                // Fast missed both capitals after one newline.
                input
                    .replace("thinging", "thinking")
                    .replace("allday", "all day")
            }
        });
        assert_eq!(out, format!("{fixed_first}{gap}{fixed_second} "), "{gap:?}");
    }
}

#[test]
fn the_last_body_correction_matches_the_selected_passage_before_a_sign_off() {
    let first = "Teh peoples jumps evertime their workin were they are staying.";
    let body = format!("{first}\n\ni’ve been thinging about christmas allday");
    let corrected = "The people jump every time they're working where they are staying.";
    let expected = format!("{corrected}\n\nI’ve been thinking about Christmas all day.");
    let check = |suffix: &str| {
        let text = format!("{body}{suffix}");
        let (_, answers) = run(&text, &[], |input| {
            if input == first {
                corrected.to_owned()
            } else {
                format!("{expected}{}", suffix.replace("\n\n\n", "\n\n"))
            }
        });
        let edits = answers
            .into_iter()
            .flat_map(Result::unwrap)
            .collect::<Vec<_>>();
        assert_eq!(apply(&text, edits.clone()), format!("{expected}{suffix}"));
        edits
    };
    let selected = check("");
    assert_eq!(selected.len(), 8);
    assert_eq!(
        selected.last(),
        Some(&Correction::new(body.len() - 6..body.len(), "all day."))
    );
    for suffix in ["\n\nBest, Team", "\n\n\nBest, Team"] {
        assert_eq!(check(suffix), selected);
    }
}

#[test]
fn shorter_blank_lines_in_a_reply_leave_the_original_gap_and_name_alone() {
    let body = "We will leave tommorow";
    for newline in ["\n", "\r\n"] {
        let suffix = format!("{}Regards,{newline}Maya", newline.repeat(3));
        let text = format!("{body}{suffix}");
        let reply = "We will leave tomorrow.\n\nRegards,\nMaya";
        let (_, answers) = run(&text, &[], |_| reply.into());
        let edits = answers
            .into_iter()
            .flat_map(Result::unwrap)
            .collect::<Vec<_>>();
        assert_eq!(
            edits,
            [Correction::new(
                "We will leave ".len()..body.len(),
                "tomorrow."
            )]
        );
        let clean = format!("We will leave tomorrow.{suffix}");
        assert_eq!(apply(&text, edits), clean);
        assert_eq!(fixed(&clean, &[], |_| reply.into()), clean);
        assert_eq!(fixed(&text, &["tommorow"], |_| reply.into()), text);
    }
}

#[test]
fn an_invisible_blank_paragraph_keeps_the_next_capital_and_its_original_offsets() {
    let first = "The rain stopped.";
    for gap in [
        "\n\n",
        "\r\n\r\n",
        "\n\u{feff}\n",
        "\n\u{200b}\n",
        "\r\n\u{feff}\r\n",
        "\n\u{feff}\n\n\u{200b}\n",
        "\n\u{200b}\n\n\u{feff}\n",
        "\r\n\u{200b}\r\n\r\n\u{feff}\r\n",
        "\n\u{200b}\n\u{feff}\n \t\n\u{200b}\n",
    ] {
        for (word, capital) in [("i’ve", "I’ve"), ("i've", "I've")] {
            let text = format!("{first}{gap}{word} packed teh bags.");
            let (sent, answers) = run(&text, &[], |input| {
                if input == first {
                    first.to_owned()
                } else {
                    format!("{first}\n\nI've packed the bags.")
                }
            });
            let start = first.len() + gap.len();
            let typo = text.find("teh").unwrap();
            let edits = answers
                .into_iter()
                .flat_map(Result::unwrap)
                .collect::<Vec<_>>();
            assert_eq!(
                edits,
                [
                    Correction::new(start..start + word.len(), capital),
                    Correction::new(typo..typo + 3, "the"),
                ],
                "{gap:?}"
            );
            assert_eq!(
                apply(&text, edits),
                format!("{first}{gap}{capital} packed the bags.")
            );
            assert_eq!(
                sent[1].replace("\r\n", "\n"),
                format!("{first}\n\n{word} packed teh bags.")
            );
        }
    }
}

#[test]
fn removing_markers_in_the_reply_cannot_replace_part_of_a_blank_paragraph() {
    let gap = "\n\u{feff}\n\n\u{200b}\n";
    let text = format!("The rain stopped.{gap}i’ve packed teh bags.");
    let (_, answers) = run(&text, &[], |input| {
        input
            .replace(['\u{feff}', '\u{200b}'], "")
            .replace("i’ve", "I’ve")
            .replace("teh", "the")
    });
    let edits = answers
        .into_iter()
        .flat_map(Result::unwrap)
        .collect::<Vec<_>>();
    assert_eq!(
        edits,
        [
            Correction::new(27..33, "I’ve"),
            Correction::new(41..44, "the")
        ]
    );
    assert_eq!(
        apply(&text, edits),
        format!("The rain stopped.{gap}I’ve packed the bags.")
    );
}

#[test]
fn only_a_marker_on_its_own_line_counts_as_a_blank_paragraph() {
    for content in [
        "\u{fffc}",
        "a\u{feff}b",
        "\u{200b}text",
        "text\u{feff}",
        "\u{200d}",
        "\u{fffc}\u{200b}",
        "\u{feff}\u{200b}",
        " \u{200b}",
        "\u{feff}\t",
    ] {
        for gap in ["\n", "\n\u{feff}\n\n"] {
            let text = format!("The rain stopped.{gap}{content}\ni’ve packed the bags.");
            let (sent, _) = run(&text, &[], str::to_owned);
            assert!(
                sent[1].ends_with(&format!("{}\ni’ve packed the bags.", content.trim_start())),
                "{gap:?} {content:?}"
            );
        }
    }
}

#[test]
fn a_changed_paragraph_break_cannot_be_part_of_a_correction() {
    for text in [
        "The rain stopped.\n\u{feff}\ni’ve packed teh bags.",
        "The rain stopped.\n\u{feff}\n\n\u{200b}\ni’ve packed teh bags.",
    ] {
        for gap in [" ", "\n", "\n\n\n"] {
            let out = fixed(text, &[], |input| {
                input
                    .replace("\n\ni’ve", &format!("{gap}I’ve"))
                    .replace("teh", "the")
            });
            assert_eq!(out, text.replace("teh", "the"), "{gap:?}");
        }
    }
}

#[test]
fn crlf_inside_a_sentence_cannot_hide_a_capital_after_the_context() {
    for text in [
        "Hi Esi,\r\n\r\nWe arrived last week.\r\n\r\ni’ve been thinking about it.",
        "We arrived last week.\r\ni’ve been thinking about it.\r\nBest,\r\nKofi",
    ] {
        let out = fixed(text, &[], |input| {
            input.replace("\r\n", "\n").replace("i’ve", "I’ve")
        });
        assert_eq!(out, text.replace("i’ve", "I’ve"));
    }
}

#[test]
fn paragraph_context_respects_the_request_limit_and_keeps_non_whitespace() {
    let prefix = "We arrived last week.\n";
    let second = format!(
        "I was thinking about {}",
        "x".repeat(4_000 - prefix.len() - "I was thinking about ".len())
    );
    let (sent, _) = run(&format!("{prefix}{second}"), &[], str::to_owned);
    assert_eq!(sent[1], second);

    let text = "We arrived last week.\n\n123 456 789\n\nI was thinking about it.";
    let (sent, _) = run(text, &[], str::to_owned);
    assert_eq!(sent[1], text);
}

#[test]
fn web_passage_keeps_the_apostrophe_in_later_sentence_context() {
    let text = "Teh peoples jumps evertime their workin were they are staying.\n\ni’ve been thinging about christmas allday. It was fun.";
    let (sent, answers) = run(text, &[], |input| {
        input
            .replace(
                "Teh peoples jumps evertime their workin ",
                "The people jump every time their working ",
            )
            .replace(
                "i’ve been thinging about christmas allday.",
                "I've been thinking about Christmas all day.",
            )
    });
    let expected = "The people jump every time their working were they are staying.\n\nI’ve been thinking about Christmas all day. It was fun.";
    assert_eq!(sent.last().unwrap(), expected);
    assert_eq!(
        apply(text, answers.into_iter().flat_map(Result::unwrap).collect()),
        expected
    );
}
