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

#[test]
fn instant_spelling_only_fix_works_without_a_model_and_preserves_undo() {
    use std::{pin::pin, sync::Mutex, time::Duration};

    use futures::{FutureExt, channel::mpsc};
    use gram::{
        SystemClock, config,
        provider::{ConfiguredRewriter, local::LocalProvider},
        spelling::practice_corrector,
    };
    use gram_core::{
        CaughtKey, Command, Core, Dictionary, Rewriter, SurfaceState, Trigger,
        platform::{FieldGeometry, ScreenRect},
        testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
    };

    let data = tempfile::tempdir().unwrap();
    let local = LocalProvider::installed_under(data.path().into(), None, SystemClock);
    let provider = ConfiguredRewriter::from_snapshot(config::SharedConfig::default(), Some(local));
    assert!(provider.download_offer(Trigger::Fix).is_some());
    let config = config::parse(
        "dictionary = ['runing']\n[labs]\ninstant_spelling_only_fix = true\npeek_before_fix = true",
    )
    .unwrap();
    let dictionary = Dictionary::default();
    dictionary.replace(config.dictionary.iter().cloned());
    let original = "We was runing near `teh` and teh dog.";
    let mut field = FakeField::new(original);
    let bounds = ScreenRect {
        x: 100.,
        y: 200.,
        width: 480.,
        height: 40.,
    };
    let area = ScreenRect {
        x: 0.,
        y: 0.,
        width: 900.,
        height: 600.,
    };
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: area,
        work_area: area,
    });
    let adapter = FakePlatformAdapter::new(field);
    let ai = FakeCorrector::new([]);
    let clock = FakeClock::default();
    let mut core = Core::new(adapter.clone(), ai.clone(), clock.clone())
        .with_spelling_corrector(practice_corrector(&dictionary))
        .with_rewriter(provider);
    let (send, receive) = mpsc::unbounded();
    let last = Mutex::new(SurfaceState::Idle);
    let mut run = pin!(core.run(receive, |state| *last.lock().unwrap() = state));
    let mut step = |command| {
        send.unbounded_send(command).unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    };
    step(Command::ConfigChanged(config));
    step(Command::Trigger(Trigger::Review));
    assert!(
        matches!(*last.lock().unwrap(), SurfaceState::Rewrite { .. }),
        "Review still offers the model"
    );
    assert_eq!(adapter.read_count(), 0);
    step(Command::Trigger(Trigger::Fix));
    assert_eq!(adapter.replace_count(), 0);
    let SurfaceState::Peek { frame, .. } = last.lock().unwrap().clone() else {
        panic!("expected a spelling preview");
    };
    step(Command::SurfaceDrawn(frame));
    clock.advance(Duration::from_millis(250));
    step(Command::Trigger(Trigger::Fix));
    assert_eq!(
        adapter.field_text().unwrap(),
        "We was runing near `teh` and the dog."
    );
    assert!(ai.requests().is_empty());
    step(Command::ConfigChanged(Default::default()));
    assert!(adapter.press_key(CaughtKey::Undo));
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(adapter.field_text().unwrap(), original);
    assert_eq!(data.path().read_dir().unwrap().count(), 0);
}
