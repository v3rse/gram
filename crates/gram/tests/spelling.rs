#[tokio::test]
async fn clean_offline_profile_fixes_and_undoes_practice_sentence_without_grammar_files() {
    use gram::SystemClock;
    use gram::spelling::fix_practice_text;
    use gram_core::{Dictionary, PRACTICE_FIXED, PRACTICE_TEXT};

    let mut setup = gram_core::OnboardingFlow::new(true, false);
    setup.advance(0);
    setup.skip();
    assert_eq!(setup.step(), gram_core::OnboardingStep::Practice);
    let fixed = fix_practice_text(&Dictionary::default(), &SystemClock, &setup.practice().text)
        .await
        .unwrap()
        .expect("built-in spelling must fix the practice sentence without grammar files");
    assert_eq!(fixed.text, PRACTICE_FIXED);
    assert_eq!(fixed.changes.len(), 2);
    assert_eq!(fixed.undo.apply(&fixed.text), Ok(PRACTICE_TEXT.to_owned()));
}

#[tokio::test]
async fn live_practice_spelling_uses_the_local_engine_and_the_dictionary() {
    use gram::SystemClock;
    use gram::spelling::spell_practice_text;
    use gram_core::Dictionary;

    let text = "Keep teh dog runing";
    let found = spell_practice_text(&Dictionary::default(), &SystemClock, text)
        .await
        .unwrap();
    let words: Vec<_> = found
        .iter()
        .map(|c| (&text[c.range.clone()], c.replacement.as_str()))
        .collect();
    assert_eq!(words, [("teh", "the"), ("runing", "running")]);

    // Clean text asks for nothing.
    let clean = spell_practice_text(&Dictionary::default(), &SystemClock, "Keep the dog")
        .await
        .unwrap();
    assert!(clean.is_empty());

    // A Dictionary word is Protected text, so live spelling leaves it alone.
    let dictionary = Dictionary::default();
    dictionary.replace(["teh".to_owned()]);
    let found = spell_practice_text(&dictionary, &SystemClock, text)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(&text[found[0].range.clone()], "runing");

    // A literal path keeps its typo-like segment; the same word in prose is still fixed.
    let text = "Set PATH=/opt/teh/bin then I sent teh file";
    let found = spell_practice_text(&Dictionary::default(), &SystemClock, text)
        .await
        .unwrap();
    let words: Vec<_> = found
        .iter()
        .map(|c| (c.range.start, c.replacement.as_str()))
        .collect();
    assert_eq!(words, [(text.rfind("teh").unwrap(), "the")]);

    // A finished inline code span is Protected text: Accept's fresh check finds nothing.
    let found = spell_practice_text(&Dictionary::default(), &SystemClock, "Type `teh words`")
        .await
        .unwrap();
    assert!(found.is_empty());
}

#[tokio::test]
async fn live_practice_spelling_undoes_and_keeps_quoted_words_with_the_real_engine() {
    use gram::SystemClock;
    use gram::spelling::spell_practice_text;
    use gram_core::{Dictionary, LiveSpelling, apply_corrections_to_text};

    let dictionary = Dictionary::default();
    for typed in [
        "Keep 'teh' ",
        "Keep \u{2018}teh\u{2019} ",
        "Keep \"teh\" ",
        "Keep 2teh ",
        "I sent teh file ",
    ] {
        for keep in [false, true] {
            let mut live = LiveSpelling::new("");
            for ch in typed.chars() {
                let next = format!("{}{ch}", live.text());
                if let Some(request) = live.edit(&next) {
                    let found = spell_practice_text(&dictionary, &SystemClock, &request.text).await;
                    live.answer(&request, found);
                }
            }
            let offer = live
                .offer()
                .cloned()
                .unwrap_or_else(|| panic!("no offer: {typed}"));
            assert_eq!(
                (offer.original.as_str(), offer.replacement.as_str()),
                ("teh", "the")
            );
            if keep {
                assert!(live.keep());
                let found = spell_practice_text(&dictionary, &SystemClock, live.text())
                    .await
                    .unwrap();
                let fix = apply_corrections_to_text(live.text(), found).unwrap();
                let left = fix.map(|fix| live.without_kept(fix).unwrap());
                assert!(
                    left.flatten().is_none_or(|fix| !fix.text.contains("the")),
                    "Keep held for {typed}"
                );
            } else {
                let fresh = spell_practice_text(&dictionary, &SystemClock, live.text()).await;
                assert!(live.confirm(fresh), "{typed}");
                let fixed = live.accept().unwrap();
                assert_eq!(fixed, typed.replacen("teh", "the", 1));
                assert_eq!(live.undoable(), Some(("teh", "the")), "{typed}");
                assert_eq!(live.undo().as_deref(), Some(typed));
            }
        }
    }
}

#[tokio::test]
async fn live_practice_spelling_asks_once_per_unchanged_occurrence_with_the_real_engine() {
    use gram::SystemClock;
    use gram::spelling::spell_practice_text;
    use gram_core::{Dictionary, LiveSpelling};

    let dictionary = Dictionary::default();
    for typed in [
        "Keep 'teh' ",
        "Keep \u{2018}teh\u{2019} ",
        "Keep 2teh ",
        "Keep teh ",
    ] {
        let mut live = LiveSpelling::new("");
        let mut asked = 0;
        for ch in typed.chars() {
            let next = format!("{}{ch}", live.text());
            if let Some(request) = live.edit(&next) {
                asked += 1;
                let found = spell_practice_text(&dictionary, &SystemClock, &request.text).await;
                live.answer(&request, found);
            }
        }
        assert_eq!(asked, 2, "{typed}");
        let fresh = spell_practice_text(&dictionary, &SystemClock, live.text()).await;
        assert!(live.confirm(fresh));
        live.accept().unwrap();
        let restored = live.undo().unwrap();
        // Retyping only the trailing space asks nothing.
        assert!(live.edit(&restored[..restored.len() - 1]).is_none());
        assert!(live.edit(&restored).is_none(), "{typed}");
        // A prefix before the checked word, then a space, asks nothing either.
        let start = restored.find("teh").unwrap();
        let mut prefixed = restored.clone();
        prefixed.insert(start, '2');
        if !restored.contains("2teh") {
            assert!(live.edit_at(&prefixed, start + 1).is_none());
            assert!(live.edit(&format!("{prefixed} ")).is_none(), "{typed}");
        }
    }
}
