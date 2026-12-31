use super::*;

async fn apply(
    field: &Fake,
    range: Range<usize>,
    replacement: &str,
    guard: ReplaceGuard,
) -> PlatformResult<ReplaceOutcome> {
    let mut expected = fake_snapshot(field).await;
    if guard == ReplaceGuard::TextOnly {
        expected.selection = None;
    }
    crate::rewrite_blocks::replace(
        field,
        GuardedReplace {
            field: &FieldId("chromium".into()),
            expected: &expected,
            guard,
            edits: &[Correction::new(range, replacement)],
        },
    )
    .await
}

#[tokio::test]
async fn an_unsafe_later_move_refuses_the_whole_rewrite_and_inverse_before_selecting() {
    let original = "🙂 first note.\nPlease send teh and teh notes.";
    let result = "🙂 Formal note.\nPlease send the and teh notes.";
    for (before, after, guard) in [
        (original, result, ReplaceGuard::Snapshot),
        (result, original, ReplaceGuard::TextOnly),
    ] {
        let field = Fake::new(before, 2);
        field.state.lock().unwrap().inline_preview = true;
        assert_eq!(
            apply(&field, 0..before.len(), after, guard).await,
            Err(PlatformError::Changed)
        );
        assert!(field.calls().is_empty());
        assert_eq!(field.text(), before);
        assert_eq!(field.state.lock().unwrap().caret, 2);

        // The same text with a plain second block permits both edits.
        {
            let mut state = field.state.lock().unwrap();
            state.inline_preview = false;
            state.moves.clear();
        }
        assert_eq!(
            apply(&field, 0..before.len(), after, guard).await,
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(field.text(), after);
        let state = field.state.lock().unwrap();
        assert_eq!(state.writes, 2);
        // The second live move uses the new length, unlike its preflight.
        let (old_end, new_end) = if guard == ReplaceGuard::Snapshot {
            (7, 8)
        } else {
            (8, 7)
        };
        assert_eq!(state.moves.len(), 4);
        assert_eq!(state.moves[1].0, old_end..old_end);
        assert_eq!(state.moves[3].0, new_end..new_end);
    }
}

#[tokio::test]
async fn preflight_uses_original_character_positions_for_deletions_and_later_moves() {
    let original = "🙂 café now\nmore tea\nPlease send teh and teh notes.";
    let result = "🙂 café\ntea\nPlease send the and teh notes.";
    let field = Fake::new(original, 1);
    field.state.lock().unwrap().inline_preview = true;
    assert_eq!(
        apply(&field, 0..original.len(), result, ReplaceGuard::Snapshot).await,
        Err(PlatformError::Changed)
    );
    assert!(field.calls().is_empty());
    assert_eq!(
        field.state.lock().unwrap().moves,
        [(1..1, 10..10), (10..10, 16..16), (16..16, 33..35)]
    );
}

#[tokio::test]
async fn one_batch_skips_blank_blocks_and_one_inverse_restores_the_passage() {
    let original = "café\n\n\n\u{fffc}\n\u{feff}\u{200b}\nsecond";
    let result = "tea\n\n\n\u{fffc}\n\u{feff}\u{200b}\nlast line";
    let start = "🙂 ".len();
    let field = Fake::new(&format!("🙂 {original}!"), 2);
    field.state.lock().unwrap().selection = Some(2..2 + original.chars().count());
    assert_eq!(
        apply(
            &field,
            start..start + original.len(),
            result,
            ReplaceGuard::Snapshot
        )
        .await,
        Ok(ReplaceOutcome::complete(1))
    );
    assert_eq!(field.text(), format!("🙂 {result}!"));
    assert_eq!(field.state.lock().unwrap().writes, 2);
    field.state.lock().unwrap().selection = Some(0..1);
    assert_eq!(
        apply(
            &field,
            start..start + result.len(),
            original,
            ReplaceGuard::TextOnly
        )
        .await,
        Ok(ReplaceOutcome::complete(1))
    );
    assert_eq!(field.text(), format!("🙂 {original}!"));
    assert_eq!(field.state.lock().unwrap().writes, 4);
}

#[tokio::test]
async fn incompatible_layout_or_object_refuses_before_the_first_commit() {
    for (original, answer) in [
        ("first\n\nsecond", "new\nlast"),
        ("first\n\nsecond", "new\nextra\nlast"),
        ("first\n\nsecond", "new\n\nlast\n"),
        ("first\n\nsecond", "new\n\n\u{fffc}"),
        ("first\n\nsecond", "new\n\nlast\u{2029}line"),
        ("first\n\u{fffc}\nsecond", "new\n\nlast"),
        ("first\n\u{feff}\nsecond", "new\nadded\nlast"),
        (
            "first\n\u{200c}\u{200d}\u{2060}\nsecond",
            "new\nadded\nlast",
        ),
        ("first\n \u{a0}\nsecond", "new\n\nlast"),
    ] {
        let field = Fake::new(original, 0);
        assert_eq!(
            apply(&field, 0..original.len(), answer, ReplaceGuard::Snapshot).await,
            Err(PlatformError::Unsupported)
        );
        assert!(field.calls().is_empty());
        assert_eq!(field.text(), original);
    }
}

#[tokio::test]
async fn an_interruption_after_one_block_never_confirms_the_passage() {
    let original = "first\n\nsecond";
    let field = Fake::new(original, 0);
    field.state.lock().unwrap().unfocus_on_select_after = Some(1);
    let outcome = apply(
        &field,
        0..original.len(),
        "new\n\nlast",
        ReplaceGuard::Snapshot,
    )
    .await
    .unwrap();
    assert_eq!(outcome.applied, 0);
    assert_eq!(outcome.error, Some(PlatformError::Changed));
    assert!(!outcome.is_complete(1));
    assert_eq!(field.text(), "new\n\nsecond");
    assert_eq!(field.state.lock().unwrap().writes, 1);
}

#[tokio::test]
async fn an_unconfirmed_second_commit_stays_unconfirmed_during_undo() {
    let original = "new\n\nlast";
    let field = Fake::new(original, 0);
    field.state.lock().unwrap().lose_reply_after = Some(1);
    assert_eq!(
        apply(
            &field,
            0..original.len(),
            "first\n\nsecond",
            ReplaceGuard::TextOnly
        )
        .await,
        Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Unavailable))
    );
    assert_eq!(field.state.lock().unwrap().writes, 2);
}
