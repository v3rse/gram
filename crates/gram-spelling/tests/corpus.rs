use futures::{TryStreamExt, executor::block_on};
use gram_core::{Correction, Corrector};
use gram_spelling::SpellingCorrector;

#[test]
fn fixes_lowercase_typos_at_utf8_offsets_and_leaves_valid_text_alone() {
    let spelling = SpellingCorrector::new();
    let cases: &[(&str, &[Correction])] = &[
        ("🦊 teh quick brown fox", &[Correction::new(5..8, "the")]),
        (
            "teh adress is here",
            &[
                Correction::new(0..3, "the"),
                Correction::new(4..10, "address"),
            ],
        ),
        ("Okafor joined TEH and OpenCode.", &[]),
        ("the colour and color of the theatre and theater", &[]),
        ("they is here here.", &[]),
    ];

    for (input, expected) in cases {
        let edits = block_on(spelling.correct(input).try_collect::<Vec<_>>()).unwrap();
        assert_eq!(&edits, expected, "{input}");
    }
}
