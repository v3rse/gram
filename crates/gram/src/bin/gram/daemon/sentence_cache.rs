//! The local model's answers for sentences it has already seen.
//!
//! It holds text the user typed, so it stays in memory, stays small and is never logged. Any
//! settings change empties it. gram does not know when the screen locks, so a lock does not.

use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use gram_core::CorrectionEngine;

/// The most text the cache holds, requests and answers together.
const MAX_BYTES: usize = 64 * 1024;

/// Everything besides the text that an answer, or what gram makes of it, depends on.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Scope {
    pub engine: CorrectionEngine,
    pub model: Option<PathBuf>,
    pub prompt: &'static str,
    pub dictionary: Arc<HashSet<String>>,
}

#[derive(Default)]
struct Inner {
    scope: Option<Scope>,
    /// Counts the times the cache was emptied.
    generation: u64,
    /// What was sent (the sentence and its context) and the answer. Least recently used first.
    entries: VecDeque<(String, String)>,
}

impl Inner {
    fn empty(&mut self) {
        self.entries = VecDeque::new();
        self.generation += 1;
    }
}

#[derive(Clone, Default)]
pub(super) struct SentenceCache(Arc<Mutex<Inner>>);

/// The cache as one run sees it. Once the cache is emptied, the run finds and leaves nothing.
pub(super) struct CacheRun {
    cache: SentenceCache,
    generation: u64,
}

impl SentenceCache {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn clear(&self) {
        let mut inner = self.lock();
        inner.scope = None;
        inner.empty();
    }

    /// Start a run. Answers from another scope are dropped.
    pub(super) fn run(&self, scope: Scope) -> CacheRun {
        let mut inner = self.lock();
        if inner.scope.as_ref() != Some(&scope) {
            inner.empty();
            inner.scope = Some(scope);
        }
        CacheRun {
            generation: inner.generation,
            cache: self.clone(),
        }
    }
}

impl CacheRun {
    fn current(&self) -> Option<MutexGuard<'_, Inner>> {
        Some(self.cache.lock()).filter(|inner| inner.generation == self.generation)
    }

    pub(super) fn get(&self, sent: &str) -> Option<String> {
        let mut inner = self.current()?;
        let at = inner.entries.iter().position(|(key, _)| key == sent)?;
        let entry = inner.entries.remove(at)?;
        let answer = entry.1.clone();
        inner.entries.push_back(entry);
        Some(answer)
    }

    pub(super) fn put(&self, sent: String, answer: String) {
        let Some(mut inner) = self.current() else {
            return;
        };
        inner.entries.retain(|(key, _)| *key != sent);
        inner.entries.push_back((sent, answer));
        let mut bytes: usize = inner.entries.iter().map(|(k, v)| k.len() + v.len()).sum();
        while bytes > MAX_BYTES {
            let Some((key, value)) = inner.entries.pop_front() else {
                break;
            };
            bytes -= key.len() + value.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        Scope {
            engine: CorrectionEngine::LocalLlm,
            model: Some("model-a".into()),
            prompt: "prompt 1",
            dictionary: Arc::default(),
        }
    }

    #[test]
    fn an_answer_is_found_again_only_for_the_same_text_and_scope() {
        let changes: [fn(&mut Scope); 4] = [
            |scope| scope.engine = CorrectionEngine::Provider,
            |scope| scope.model = Some("model-b".into()),
            |scope| scope.prompt = "prompt 2",
            |scope| scope.dictionary = Arc::new(HashSet::from(["teh".to_owned()])),
        ];
        for change in changes {
            let cache = SentenceCache::default();
            let run = cache.run(scope());
            run.put("Teh cat.".into(), "The cat.".into());
            assert_eq!(run.get("Teh cat.").as_deref(), Some("The cat."));
            assert_eq!(run.get("Teh dog."), None);
            assert!(cache.run(scope()).get("Teh cat.").is_some());

            let mut other = scope();
            change(&mut other);
            assert_eq!(cache.run(other).get("Teh cat."), None);
            // Changing back does not bring it back: it is gone.
            assert_eq!(cache.run(scope()).get("Teh cat."), None);
        }
    }

    #[test]
    fn a_run_from_before_the_cache_was_emptied_leaves_nothing_in_it() {
        let cache = SentenceCache::default();
        let run = cache.run(scope());
        cache.clear();
        run.put("Teh cat.".into(), "The cat.".into());
        assert_eq!(run.get("Teh cat."), None);
        assert!(cache.lock().entries.is_empty());
    }

    #[test]
    fn the_oldest_unused_answers_go_first_when_it_is_full() {
        let cache = SentenceCache::default();
        let run = cache.run(scope());
        let text = |i: usize| format!("{i:04}{}", "x".repeat(1_020));
        for i in 0..32 {
            run.put(text(i), text(i));
        }
        assert!(
            run.get(&text(0)).is_some(),
            "full, with nothing dropped yet"
        );
        run.put(text(32), text(32));
        assert!(run.get(&text(0)).is_some(), "used a moment ago");
        assert_eq!(run.get(&text(1)), None);
        let held: usize = cache
            .lock()
            .entries
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum();
        assert!(held <= MAX_BYTES, "{held}");
    }
}
