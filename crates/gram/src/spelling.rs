use gram_core::{
    Clock, Correction, CorrectionPipeline, CorrectionStream, Corrector, Dictionary, SurfaceError,
    TextFix, fix_text,
};
use gram_spelling::SpellingCorrector;
use std::sync::{Arc, OnceLock};

struct SharedSpelling(Arc<SpellingCorrector>);

impl Corrector for SharedSpelling {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.0.correct(text)
    }
}

/// Keep Practice independent of the desktop engine and all downloaded files.
pub async fn fix_practice_text(
    dictionary: &Dictionary,
    clock: &impl Clock,
    passage: &str,
) -> Result<Option<TextFix>, SurfaceError> {
    fix_text(&practice_corrector(dictionary), clock, passage).await
}

/// Shared spelling and protection rules for Practice and Instant spelling-only Fix.
pub fn practice_corrector(dictionary: &Dictionary) -> CorrectionPipeline {
    CorrectionPipeline::spelling_only(SharedSpelling(shared_spelling()))
        .with_lexical_capitals(gram_spelling::has_lexical_capital)
        .share_dictionary(dictionary.clone())
}

fn shared_spelling() -> Arc<SpellingCorrector> {
    static SPELLING: OnceLock<Arc<SpellingCorrector>> = OnceLock::new();
    Arc::clone(SPELLING.get_or_init(|| Arc::new(SpellingCorrector::new())))
}

/// Check `passage` with the built-in spelling engine alone for Practice and
/// read-only spelling suggestions. It runs on this computer whatever engine is configured, and
/// the pipeline keeps the Dictionary and Protected text out of its corrections.
pub async fn spell_practice_text(
    dictionary: &Dictionary,
    clock: &impl Clock,
    passage: &str,
) -> Result<Vec<Correction>, SurfaceError> {
    Ok(fix_practice_text(dictionary, clock, passage)
        .await?
        .map(|fix| fix.undo.original_corrections())
        .unwrap_or_default())
}
