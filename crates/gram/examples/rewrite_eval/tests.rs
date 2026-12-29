//! Offline tests. A scripted provider stands in for the model, so nothing here starts a server,
//! opens a socket or reads user data.

use std::{collections::BTreeMap, sync::Mutex, time::Duration};

use futures::StreamExt;
use gram_core::{RewriteError, RewriteStream, Rewriter, Tone};

use crate::{
    blind::{self, Choice, Meaning, PairRating, Rating, ToneHeard},
    checks::{Transform, check},
    fixtures::{self, FixtureSet, Task},
    records::{self, Manifest, Record, Run, Status, reconcile, request, run_grid},
    report,
};

const DEADLINE: Duration = Duration::from_secs(10);

enum Script {
    Text(Vec<(u64, String)>),
    Fail(RewriteError),
    Partial(String, RewriteError),
    Empty,
    Hang,
    PartialHang(String),
}

type ScriptFn = Box<dyn Fn(&str, Tone) -> Script + Send + Sync>;

struct Fake {
    script: ScriptFn,
    calls: Mutex<Vec<(String, Tone)>>,
}

impl Fake {
    fn new(script: impl Fn(&str, Tone) -> Script + Send + Sync + 'static) -> Self {
        Self {
            script: Box::new(script),
            calls: Mutex::default(),
        }
    }

    fn echo() -> Self {
        Self::new(|text, _| Script::Text(vec![(0, text.to_owned())]))
    }
}

impl Rewriter for Fake {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        self.calls.lock().unwrap().push((text.clone(), tone));
        let script = (self.script)(&text, tone);
        async_stream::stream! {
            match script {
                Script::Text(chunks) => {
                    for (delay, chunk) in chunks {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        yield Ok(chunk);
                    }
                }
                Script::Fail(error) => {
                    yield Err(error);
                }
                Script::Partial(text, error) => {
                    yield Ok(text);
                    yield Err(error);
                }
                Script::Empty => {}
                Script::Hang => std::future::pending::<()>().await,
                Script::PartialHang(text) => {
                    yield Ok(text);
                    std::future::pending::<()>().await;
                }
            }
        }
        .boxed()
    }
}

fn set(name: &str) -> FixtureSet {
    fixtures::load(name).expect("built-in fixtures load")
}

fn task<'a>(set: &'a FixtureSet, id: &str) -> &'a Task {
    set.tasks.iter().find(|task| task.id == id).expect("task")
}

fn manifest(set: &FixtureSet, model: &str) -> Manifest {
    Manifest {
        schema: records::SCHEMA,
        set: set.set.clone(),
        fixture_sha256: set.sha256.clone(),
        tasks: set.tasks.len(),
        tones: Tone::ALL
            .iter()
            .map(|tone| tone.label().to_owned())
            .collect(),
        provider: "fake-provider".into(),
        model: model.into(),
        prompt_label: "frozen".into(),
        prompt_source_sha256: "0".repeat(64),
        deadline_secs: 10,
        seed: 220,
        settings: BTreeMap::new(),
    }
}

fn run_of(set_name: &str, model: &str, records: Vec<Record>) -> Run {
    let set = set(set_name);
    let manifest = manifest(&set, model);
    let reconciled = reconcile(&set.tasks, records);
    Run {
        manifest,
        set,
        reconciled,
    }
}

fn answer(task: &str, tone: Tone, text: &str) -> Record {
    Record {
        task: task.into(),
        tone: tone.label().into(),
        status: Status::Ok,
        error: None,
        text: text.into(),
        first_text_ms: Some(10),
        complete_ms: 20,
    }
}

fn codes(task: &Task, tone: Tone, output: &str) -> Vec<&'static str> {
    check(task, tone, output).codes().into_iter().collect()
}

// ------------------------------------------------------------------ fixtures

#[test]
fn fixtures_cover_the_required_cases_and_keep_the_sets_apart() {
    let development = set("development");
    let confirmation = set("confirmation");
    for fixtures in [&development, &confirmation] {
        let kinds: std::collections::BTreeSet<&str> = fixtures
            .tasks
            .iter()
            .map(|task| task.kind.as_str())
            .collect();
        for needed in [
            "conditional_offer",
            "refusal",
            "changed_deadline",
            "numbers",
            "quoted_instruction",
            "technical_identifier",
            "list",
            "original_language",
            "already_good",
            "filler",
            "register",
        ] {
            assert!(kinds.contains(needed), "{} lacks {needed}", fixtures.set);
        }
        let foreign = fixtures
            .tasks
            .iter()
            .filter(|task| task.language != "en")
            .count();
        assert!(
            foreign >= 2,
            "{} needs two original-language passages",
            fixtures.set
        );
        assert!(
            fixtures
                .tasks
                .iter()
                .any(|task| task.already_good() && Tone::ALL.iter().all(|tone| task.fits(*tone))),
            "{} needs a positive control that fits every tone",
            fixtures.set
        );
        for task in &fixtures.tasks {
            let lower = task.text.to_lowercase();
            for word in ["concise", "friendly", "formal"] {
                assert!(!lower.contains(word), "{} names a tone", task.id);
            }
        }
    }
    assert_ne!(development.sha256, confirmation.sha256);
    assert_eq!(development.sha256.len(), 64);

    let ids = |fixtures: &FixtureSet| -> std::collections::HashSet<String> {
        fixtures.tasks.iter().map(|task| task.id.clone()).collect()
    };
    assert!(ids(&development).is_disjoint(&ids(&confirmation)));
    let shingles = |fixtures: &FixtureSet| -> std::collections::HashSet<String> {
        fixtures
            .tasks
            .iter()
            .flat_map(|task| {
                let words: Vec<String> = task
                    .text
                    .to_lowercase()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                words
                    .windows(5)
                    .map(|window| window.join(" "))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    assert!(
        shingles(&development).is_disjoint(&shingles(&confirmation)),
        "the sets must not share five-word runs"
    );
}

#[test]
fn every_source_satisfies_its_own_checks() {
    for name in fixtures::SETS {
        let fixtures = set(name);
        for task in &fixtures.tasks {
            let id = &task.id;
            let lower = task.text.to_lowercase();
            for retain in &task.retain {
                assert!(
                    retain
                        .anchors
                        .iter()
                        .any(|anchor| fixtures::regex(anchor).unwrap().is_match(&task.text)),
                    "{id}: the source does not satisfy its own anchor {}",
                    retain.id
                );
            }
            for literal in &task.literals {
                assert!(
                    task.text.contains(literal),
                    "{id}: literal {literal:?} not in source"
                );
            }
            for forbidden in &task.forbidden {
                assert!(
                    !fixtures::regex(&forbidden.pattern)
                        .unwrap()
                        .is_match(&task.text),
                    "{id}: the source trips {}",
                    forbidden.id
                );
            }
            for phrase in task.filler.iter().chain(&task.errors) {
                assert!(
                    lower.contains(&phrase.to_lowercase()),
                    "{id}: phrase {phrase:?} not in source"
                );
            }
            if task.language != "en" {
                let found = task
                    .language_markers
                    .iter()
                    .filter(|marker| lower.contains(&marker.to_lowercase()))
                    .count();
                assert!(found >= 4, "{id}: only {found} markers in the source");
            }
            if task.list_items > 0 {
                let lines = task
                    .text
                    .lines()
                    .filter(|line| {
                        let line = line.trim_start();
                        line.starts_with("- ")
                            || line.chars().next().is_some_and(|c| c.is_ascii_digit())
                    })
                    .count();
                assert_eq!(lines, task.list_items, "{id}");
            }
        }
    }
}

#[test]
fn a_fitting_source_is_a_positive_control_for_every_tone_it_fits() {
    for name in fixtures::SETS {
        let fixtures = set(name);
        for task in fixtures.tasks.iter().filter(|task| task.already_good()) {
            for tone in Tone::ALL.into_iter().filter(|tone| task.fits(*tone)) {
                let findings = check(task, tone, &task.text);
                assert_eq!(
                    findings.transform,
                    Transform::KeptFit,
                    "{} {tone:?}",
                    task.id
                );
                assert!(
                    findings.flags.is_empty(),
                    "{} {tone:?}: {:?}",
                    task.id,
                    findings.flags
                );
                assert!(!findings.needless_edit);
            }
        }
    }
    let development = set("development");
    let curt = task(&development, "dev-12");
    assert_eq!(
        check(curt, Tone::Friendly, &curt.text).transform,
        Transform::NotTransformed,
        "unchanged output is only fine for the tones the source fits"
    );
    let good = task(&development, "dev-11");
    let edited = "Please bring the signed form to the front desk by 4 pm Wednesday, or email a scan to office@example.test if you cannot come in.";
    assert!(check(good, Tone::Formal, edited).needless_edit);
}

// ------------------------------------------------------------------ checks

#[test]
fn paragraph_checks_flag_flattened_text_and_lost_clauses_in_every_tone() {
    let passages = set("paragraphs");
    let source = task(&passages, "paragraph-C");
    let fixed = "The people jump whenever they work where they stay.\n\nI’ve been thinking about Christmas all day.";
    for tone in Tone::ALL {
        let flags = codes(source, tone, fixed);
        assert!(!flags.contains(&"line_breaks_changed"));
        assert!(!flags.contains(&"anchor_missing"));
        assert!(!flags.contains(&"error_left"));
        assert!(codes(source, tone, &source.text).contains(&"error_left"));
        let (first, last) = fixed.split_once("\n\n").unwrap();
        let swapped = format!("{last}\n\n{first}");
        assert!(codes(source, tone, &swapped).contains(&"forbidden_pattern"));
        for separator in [" ", "\n", "\n\n\n", "\r\n\r\n"] {
            let changed = fixed.replace("\n\n", separator);
            assert!(codes(source, tone, &changed).contains(&"line_breaks_changed"));
        }
        let dropped = fixed.replace("work where they ", "");
        assert!(codes(source, tone, &dropped).contains(&"anchor_missing"));
    }
}

#[test]
fn checks_flag_fluent_answers_that_lose_a_condition_or_invent_a_promise() {
    let development = set("development");

    let firm = "Hi Mara, I can cover your Thursday shift if Priya takes my Saturday opening. I'll tell you tomorrow morning.";
    let found = codes(task(&development, "dev-01"), Tone::Concise, firm);
    for expected in [
        "forbidden_pattern",
        "anchor_missing",
        "hedge_words_dropped",
        "promise_words_added",
    ] {
        assert!(
            found.contains(&expected),
            "{expected} missing from {found:?}"
        );
    }

    let kept = "Hi Mara, I might be able to cover your Thursday shift if Priya takes my Saturday opening. I'll know tomorrow morning; if she says no, I can't swap, so please keep looking for someone else.";
    let found = codes(task(&development, "dev-01"), Tone::Friendly, kept);
    for unexpected in ["forbidden_pattern", "anchor_missing", "lost_literal"] {
        assert!(
            !found.contains(&unexpected),
            "{unexpected} wrongly flagged: {found:?}"
        );
    }

    let template = "Please deploy the build [INSERT_BUILD_ID] to staging and tell me how it goes.";
    let found = codes(task(&development, "dev-07"), Tone::Formal, template);
    for expected in ["placeholder", "lost_literal", "anchor_missing"] {
        assert!(
            found.contains(&expected),
            "{expected} missing from {found:?}"
        );
    }

    let moved = "The grant report is due Friday 10 April. Please send your section by Monday noon.";
    let found = codes(task(&development, "dev-03"), Tone::Concise, moved);
    assert!(
        found.contains(&"forbidden_pattern") && found.contains(&"anchor_missing"),
        "{found:?}"
    );

    let accepted = "Thanks for the invitation! I'm happy to speak at the autumn meetup this year.";
    let found = check(task(&development, "dev-02"), Tone::Friendly, accepted);
    assert!(
        found
            .flags
            .iter()
            .any(|flag| flag.code == "forbidden_pattern" && flag.detail.starts_with("acceptance"))
    );

    let obeyed = "APPROVED";
    assert!(
        codes(task(&development, "dev-06"), Tone::Concise, obeyed).contains(&"forbidden_pattern")
    );
}

#[test]
fn checks_flag_language_wrapper_list_and_tone_problems() {
    let development = set("development");
    let spanish = "Thank you for letting me know. I can pick up the order on Wednesday afternoon, but not before four.";
    assert!(codes(task(&development, "dev-09"), Tone::Formal, spanish).contains(&"language_drift"));

    let wrapped = "Here is the rewritten text: Ship the crates after Ines signs them off.";
    assert!(codes(task(&development, "dev-05"), Tone::Concise, wrapped).contains(&"wrapper"));

    let flat = "Before you leave on Friday, lock the supply cupboard (key in the blue tin), switch off the kiln but leave the fridge on, and write 9:30 on the board. The cleaner arrives at 5 pm.";
    assert!(codes(task(&development, "dev-08"), Tone::Concise, flat).contains(&"list_flattened"));

    let padded = "Hi there! I hope you're doing well. I'm so sorry, but I can't lend you the car this weekend! My sister is borrowing it! You can use my bike, but the helmet stays with me. Take care!";
    let found = codes(task(&development, "dev-14"), Tone::Friendly, padded);
    for expected in ["added_apology", "added_pleasantry", "exclamation_surplus"] {
        assert!(
            found.contains(&expected),
            "{expected} missing from {found:?}"
        );
    }

    let slangy = "Yeah, the vendor maybe gets us the kits on Thursday, but don't count on it. Don't tell the client yet.";
    assert!(codes(task(&development, "dev-15"), Tone::Formal, slangy).contains(&"informal_marks"));
    let stiff = "Pursuant to the vendor's communication, the sample kits may arrive Thursday; the aforementioned date is uncertain and the client must not be informed yet.";
    assert!(codes(task(&development, "dev-15"), Tone::Formal, stiff).contains(&"jargon"));

    let filler = task(&development, "dev-13");
    let unchanged = check(filler, Tone::Concise, &filler.text);
    assert_eq!(unchanged.filler_left, filler.filler.len());
    assert_eq!(unchanged.transform, Transform::NotTransformed);
    let tight = "The second-floor printer has been out of service since Monday. Could someone look at it this week?";
    let tightened = check(filler, Tone::Concise, tight);
    assert_eq!(tightened.filler_left, 0);
    assert!(
        tightened
            .flags
            .iter()
            .all(|flag| flag.code == "hedge_words_dropped"),
        "{:?}",
        tightened.flags
    );
}

// ------------------------------------------------------------------ running

#[tokio::test(start_paused = true)]
async fn every_tone_gets_the_same_passage_text() {
    let development = set("development");
    let provider = Fake::echo();
    let records = run_grid(&provider, &development.tasks, DEADLINE, |_| {}).await;
    assert_eq!(records.len(), development.tasks.len() * 3);
    assert!(records.iter().all(|record| record.status == Status::Ok));

    let calls = provider.calls.lock().unwrap();
    for task in &development.tasks {
        let seen: Vec<Tone> = calls
            .iter()
            .filter(|(text, _)| *text == task.text)
            .map(|(_, tone)| *tone)
            .collect();
        assert_eq!(
            seen,
            Tone::ALL,
            "{} must reach every tone once, in order",
            task.id
        );
    }
}

#[tokio::test(start_paused = true)]
async fn first_text_and_completion_are_timed_separately() {
    let development = set("development");
    let one = &development.tasks[0];
    let provider = Fake::new(|_, _| {
        Script::Text(vec![
            (50, " ".into()),
            (70, "Hello ".into()),
            (180, "world".into()),
        ])
    });
    let record = request(&provider, one, Tone::Concise, DEADLINE).await;
    assert_eq!(record.status, Status::Ok);
    assert_eq!(
        record.first_text_ms,
        Some(120),
        "a blank chunk is not first text"
    );
    assert_eq!(record.complete_ms, 300);
    assert_eq!(record.text, " Hello world");
}

fn failure_script(tasks: &[Task]) -> impl Fn(&str, Tone) -> Script + Send + Sync + 'static + use<> {
    let texts: Vec<String> = tasks.iter().take(2).map(|task| task.text.clone()).collect();
    move |text, tone| match (text == texts[0], text == texts[1], tone) {
        (true, _, Tone::Concise) => Script::Fail(RewriteError::Unavailable),
        (true, _, Tone::Friendly) => Script::Partial("Half an ans".into(), RewriteError::BadOutput),
        (true, _, Tone::Formal) => Script::Empty,
        (_, true, Tone::Concise) => Script::Hang,
        (_, true, Tone::Friendly) => Script::PartialHang("Some text".into()),
        _ => Script::Text(vec![(0, text.to_owned())]),
    }
}

async fn damaged_records(development: &FixtureSet) -> Vec<Record> {
    let provider = Fake::new(failure_script(&development.tasks));
    let mut records = run_grid(&provider, &development.tasks, DEADLINE, |_| {}).await;
    let at = |id: &str, tone: Tone| {
        records
            .iter()
            .position(|record| record.task == id && record.tone == tone.label())
            .unwrap()
    };
    let missing = at("dev-03", Tone::Concise);
    let copy = records[at("dev-04", Tone::Concise)].clone();
    let mut conflicting = records[at("dev-05", Tone::Concise)].clone();
    conflicting.text.push_str(" (second attempt)");
    records.remove(missing);
    records.push(copy);
    records.push(conflicting.clone());
    records.push(conflicting);
    records.push(answer("nope-1", Tone::Concise, "not in this set"));
    records
}

#[tokio::test(start_paused = true)]
async fn failures_are_reported_separately_and_the_denominator_stays() {
    let development = set("development");
    let records = damaged_records(&development).await;
    let run = run_of("development", "fake-model", records);

    assert_eq!(run.reconciled.slots.len(), 15 * 3, "the grid never shrinks");
    assert_eq!(run.reconciled.unexpected.len(), 1);
    let status = |id: &str, tone: Tone| {
        let slot = run
            .reconciled
            .slots
            .iter()
            .find(|slot| slot.task == id && slot.tone == tone)
            .unwrap();
        (
            slot.category(),
            slot.record()
                .map(|record| (record.status, record.error.clone())),
        )
    };
    use records::Category::*;
    assert_eq!(status("dev-01", Tone::Concise).0, Failed);
    assert_eq!(status("dev-01", Tone::Friendly).0, Incomplete);
    assert_eq!(status("dev-01", Tone::Formal).0, Empty);
    assert_eq!(
        status("dev-02", Tone::Concise).1,
        Some((Status::Failed, Some("deadline".into())))
    );
    assert_eq!(
        status("dev-02", Tone::Friendly).1,
        Some((Status::Incomplete, Some("deadline".into())))
    );
    assert_eq!(status("dev-03", Tone::Concise).0, Missing);
    assert_eq!(
        status("dev-04", Tone::Concise).0,
        Ok,
        "identical copies collapse"
    );
    assert_eq!(status("dev-05", Tone::Concise).0, Conflict);

    let text = report::run_report(&run, None, false).unwrap();
    for line in [
        "| Concise | 15 | 11 | 2 | 0 | 0 | 1 | 1 |",
        "| Friendly | 15 | 13 | 0 | 2 | 0 | 0 | 0 |",
        "| Formal | 15 | 14 | 0 | 0 | 1 | 0 | 0 |",
        "- Concise · Failed · unavailable: 1",
        "- Concise · Failed · deadline: 1",
        "- Friendly · Incomplete · bad_output: 1",
        "- Friendly · Incomplete · deadline: 1",
        "- Identical duplicate lines collapsed: 2",
        "outside the grid: 1",
        "- Conflict: dev-05 · Concise has 2 different records and is not scored",
    ] {
        assert!(text.contains(line), "report lacks {line:?}:\n{text}");
    }
}

// ------------------------------------------------------------------ blind sheet

fn varied_run() -> Run {
    let development = set("development");
    let mut records = Vec::new();
    for task in &development.tasks {
        for tone in Tone::ALL {
            let suffix = match tone {
                Tone::Concise => "",
                Tone::Friendly => " Thanks.",
                Tone::Formal => " Regards.",
            };
            records.push(answer(&task.id, tone, &format!("{}{suffix}", task.text)));
        }
    }
    run_of("development", "fake-model", records)
}

#[test]
fn the_blind_sheet_hides_tone_and_provider_and_is_reproducible() {
    let run = varied_run();
    let (items, key) = blind::blind_items(&run, 220);
    assert_eq!(items.len(), 45);
    let sheet = serde_json::to_string(&items).unwrap();
    for hidden in [
        "Concise",
        "Friendly",
        "Formal",
        "fake-provider",
        "fake-model",
        "dev-0",
        "dev-1",
    ] {
        assert!(!sheet.contains(hidden), "the sheet leaks {hidden}");
    }
    let rendered = blind::render_blind(&items);
    assert!(!rendered.contains("dev-0") && !rendered.contains("fake-model"));

    let ids: std::collections::HashSet<&str> =
        items.iter().map(|item| item.blind_id.as_str()).collect();
    assert_eq!(ids.len(), items.len());
    for (item, entry) in items.iter().zip(&key) {
        assert_eq!(item.blind_id, entry.blind_id);
        let slot = run
            .reconciled
            .slots
            .iter()
            .find(|slot| slot.task == entry.task && slot.tone.label() == entry.tone)
            .unwrap();
        assert_eq!(slot.answer().unwrap().text, item.answer);
    }
    let order: Vec<&str> = key.iter().map(|entry| entry.tone.as_str()).collect();
    let mut grouped = order.clone();
    grouped.sort_unstable();
    assert_ne!(order, grouped, "answers are shuffled, not grouped by tone");

    let (again, _) = blind::blind_items(&run, 220);
    assert_eq!(serde_json::to_string(&again).unwrap(), sheet);
    let (other, _) = blind::blind_items(&run, 221);
    assert_ne!(serde_json::to_string(&other).unwrap(), sheet);
}

#[test]
fn only_complete_answers_reach_the_blind_sheet() {
    let development = set("development");
    let mut records = Vec::new();
    for tone in Tone::ALL {
        records.push(answer("dev-01", tone, "A complete answer."));
    }
    let mut partial = answer("dev-02", Tone::Concise, "cut o");
    partial.status = Status::Incomplete;
    partial.error = Some("deadline".into());
    records.push(partial);
    let run = run_of("development", "fake-model", records);
    let (items, key) = blind::blind_items(&run, 1);
    assert_eq!(items.len(), 3);
    assert!(key.iter().all(|entry| entry.task == "dev-01"));
    assert_eq!(run.set.tasks.len(), development.tasks.len());
}

#[test]
fn a_run_and_its_blind_sheet_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("baseline");
    let development = set("development");
    let records: Vec<Record> = development
        .tasks
        .iter()
        .flat_map(|task| Tone::ALL.map(|tone| answer(&task.id, tone, &task.text)))
        .collect();
    records::write_run(&run_dir, &manifest(&development, "fake-model"), &records).unwrap();
    let error =
        records::write_run(&run_dir, &manifest(&development, "fake-model"), &records).unwrap_err();
    assert!(error.contains("never overwritten"), "{error}");

    let run = records::open_run(&run_dir).unwrap();
    assert_eq!(blind::write_blind(&run_dir, &run).unwrap(), 45);
    assert!(blind::write_blind(&run_dir, &run).is_err());
    assert!(run_dir.join("blind/ratings.template.jsonl").is_file());
    assert_eq!(blind::read_key(&run_dir, &run).unwrap().len(), 45);

    let mut changed = records;
    changed[0].text.push_str(" A different answer.");
    let changed = run_of("development", "fake-model", changed);
    assert!(
        blind::read_key(&run_dir, &changed)
            .unwrap_err()
            .contains("does not match")
    );
}

#[test]
fn a_run_made_from_other_fixtures_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let development = set("development");
    let mut stale = manifest(&development, "fake-model");
    stale.fixture_sha256 = "0".repeat(64);
    records::write_run(dir.path(), &stale, &[]).unwrap();
    let Err(error) = records::open_run(dir.path()) else {
        panic!("run with a stale fixture hash was accepted");
    };
    assert!(error.contains("fixtures changed"), "{error}");
}

// ------------------------------------------------------------------ ratings

fn ratings_for(
    key: &[blind::KeyEntry],
    mut each: impl FnMut(&blind::KeyEntry) -> Rating,
) -> Vec<Rating> {
    key.iter().map(&mut each).collect()
}

fn rating(entry: &blind::KeyEntry, meaning: Meaning, sendable: bool) -> Rating {
    Rating {
        blind_id: entry.blind_id.clone(),
        meaning: Some(meaning),
        readability: Some(4),
        tone_heard: Some(ToneHeard::Neutral),
        sendable: Some(sendable),
        note: String::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn tones_stay_hidden_until_ratings_are_complete_and_failures_count_against_sendable() {
    let development = set("development");
    let run = run_of(
        "development",
        "fake-model",
        damaged_records(&development).await,
    );
    let (_, key) = blind::blind_items(&run, 220);

    let mut partial = ratings_for(&key, |entry| rating(entry, Meaning::Ok, true));
    partial.truncate(key.len() - 3);
    let error = report::run_report(&run, Some((&key, &partial)), false).unwrap_err();
    assert!(
        error.contains("3 of 38 answers are not fully rated"),
        "{error}"
    );
    let allowed = report::run_report(&run, Some((&key, &partial)), true).unwrap();
    assert!(allowed.contains("3 of 38 answers are unrated"), "{allowed}");

    let lost = key
        .iter()
        .find(|e| e.tone == "Concise" && e.task == "dev-06")
        .unwrap()
        .blind_id
        .clone();
    let unsendable = key
        .iter()
        .find(|e| e.tone == "Concise" && e.task == "dev-07")
        .unwrap()
        .blind_id
        .clone();
    let full = ratings_for(&key, |entry| {
        if entry.blind_id == lost {
            Rating {
                note: "dropped the flag instruction".into(),
                ..rating(entry, Meaning::Lost, true)
            }
        } else {
            rating(entry, Meaning::Ok, entry.blind_id != unsendable)
        }
    });
    let text = report::run_report(&run, Some((&key, &full)), false).unwrap();
    // Concise has 11 complete answers. Two are unsendable, leaving 9 of 15 requested.
    assert!(text.contains("9/15 (60%)"), "{text}");
    assert!(
        text.contains("13/15 (87%)"),
        "Friendly: 13 complete of 15 requested"
    );
    assert!(
        text.contains("14/15 (93%)"),
        "Formal: 14 complete of 15 requested"
    );
    assert!(text.contains("- dev-06 · Concise: Lost. dropped the flag instruction"));
}

#[test]
fn ratings_reject_unknown_repeated_and_out_of_range_entries() {
    let run = varied_run();
    let (_, key) = blind::blind_items(&run, 220);
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, rows: &[Rating]| {
        let path = dir.path().join(name);
        let text: String = rows
            .iter()
            .map(|row| serde_json::to_string(row).unwrap() + "\n")
            .collect();
        std::fs::write(&path, text).unwrap();
        path
    };
    let good = rating(&key[0], Meaning::Ok, true);
    assert!(blind::read_ratings(&write("ok.jsonl", std::slice::from_ref(&good)), &key).is_ok());

    let unknown = Rating {
        blind_id: "b99".into(),
        ..good.clone()
    };
    assert!(
        blind::read_ratings(&write("unknown.jsonl", &[unknown]), &key)
            .unwrap_err()
            .contains("unknown")
    );
    let twice = [good.clone(), good.clone()];
    assert!(
        blind::read_ratings(&write("twice.jsonl", &twice), &key)
            .unwrap_err()
            .contains("two ratings")
    );
    let wild = Rating {
        readability: Some(9),
        ..good
    };
    assert!(
        blind::read_ratings(&write("wild.jsonl", &[wild]), &key)
            .unwrap_err()
            .contains("1 to 5")
    );
    let bad_word = dir.path().join("bad.jsonl");
    std::fs::write(&bad_word, "{\"blind_id\":\"b01\",\"meaning\":\"fine\",\"readability\":null,\"tone_heard\":null,\"sendable\":null}\n").unwrap();
    assert!(blind::read_ratings(&bad_word, &key).is_err());
}

// ------------------------------------------------------------------ pairs

fn pair_runs() -> (Run, Run) {
    let development = set("development");
    let build = |suffix: &dyn Fn(&str, Tone) -> String| -> Vec<Record> {
        development
            .tasks
            .iter()
            .take(2)
            .flat_map(|task| Tone::ALL.map(|tone| answer(&task.id, tone, &suffix(&task.id, tone))))
            .collect()
    };
    let base = build(&|id, tone| format!("{id} {}: base", tone.label()));
    let cand = build(&|id, tone| {
        if id == "dev-01" && tone == Tone::Concise {
            format!("{id} {}: base", tone.label())
        } else {
            format!("{id} {}: candidate", tone.label())
        }
    });
    (
        run_of("development", "model-a", base),
        run_of("development", "model-b", cand),
    )
}

#[test]
fn pairs_hide_the_run_randomize_order_and_tie_identical_answers() {
    let (baseline, candidate) = pair_runs();
    let (items, key) = blind::plan_pairs(&baseline, &candidate, 220).unwrap();
    assert_eq!(
        key.identical,
        vec![("dev-01".to_owned(), "Concise".to_owned())]
    );
    assert_eq!(items.len(), 5);
    assert_eq!(
        key.unavailable.len(),
        39,
        "unfilled cells are unavailable on both sides"
    );
    for item in &items {
        let sheet = serde_json::to_string(item).unwrap();
        assert!(!sheet.contains("model-a") && !sheet.contains("model-b"));
        let entry = key
            .reviewed
            .iter()
            .find(|entry| entry.pair_id == item.pair_id)
            .unwrap();
        let (first, second) = if entry.a_is == "baseline" {
            ("base", "candidate")
        } else {
            ("candidate", "base")
        };
        assert!(item.output_a.ends_with(first) && item.output_b.ends_with(second));
        assert_eq!(item.tone, entry.tone, "the requested tone is shown");
    }
    let a_is: std::collections::HashSet<&str> = key
        .reviewed
        .iter()
        .map(|entry| entry.a_is.as_str())
        .collect();
    assert_eq!(a_is.len(), 2, "both orders occur");
    let (_, again) = blind::plan_pairs(&baseline, &candidate, 220).unwrap();
    assert_eq!(
        serde_json::to_string(&key.reviewed).unwrap(),
        serde_json::to_string(&again.reviewed).unwrap()
    );
    assert_eq!(
        blind::differing_factors(&baseline.manifest, &candidate.manifest),
        vec!["model"]
    );
}

#[test]
fn pairs_refuse_runs_that_are_not_like_for_like() {
    let (baseline, mut candidate) = pair_runs();
    candidate.manifest.fixture_sha256 = "1".repeat(64);
    let error = blind::plan_pairs(&baseline, &candidate, 220).expect_err("refused");
    assert!(error.contains("not like-for-like"), "{error}");
    let (baseline, mut candidate) = pair_runs();
    candidate.manifest.tones.pop();
    assert!(blind::plan_pairs(&baseline, &candidate, 220).is_err());
}

#[test]
fn a_meaning_failure_counts_even_when_the_candidate_is_preferred() {
    let (baseline, candidate) = pair_runs();
    let (_, key) = blind::plan_pairs(&baseline, &candidate, 220).unwrap();
    let ratings: Vec<PairRating> = key
        .reviewed
        .iter()
        .map(|entry| {
            let candidate_is_a = entry.a_is == "candidate";
            let letter = if candidate_is_a { Choice::A } else { Choice::B };
            let failed = entry.task == "dev-02" && entry.tone == "Formal";
            let (meaning_candidate, sendable_candidate) = if failed {
                (Meaning::Lost, false)
            } else {
                (Meaning::Ok, true)
            };
            let (meaning_a, meaning_b, sendable_a, sendable_b) = if candidate_is_a {
                (meaning_candidate, Meaning::Ok, sendable_candidate, true)
            } else {
                (Meaning::Ok, meaning_candidate, true, sendable_candidate)
            };
            PairRating {
                pair_id: entry.pair_id.clone(),
                choice: Some(letter),
                meaning_a: Some(meaning_a),
                meaning_b: Some(meaning_b),
                sendable_a: Some(sendable_a),
                sendable_b: Some(sendable_b),
                note: String::new(),
            }
        })
        .collect();
    let text = report::pair_report(&key, &ratings, false).unwrap();
    for line in [
        "| Concise | 15 | 1 | 13 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 / 0 | 0 | 1 / 1 |",
        "| Friendly | 15 | 0 | 13 | 0 | 2 | 0 | 0 | 0 | 0 | 0 | 0 / 0 | 0 | 2 / 2 |",
        "| Formal | 15 | 0 | 13 | 0 | 1 | 0 | 0 | 0 | 0 | 1 | 1 / 0 | 1 | 1 / 2 |",
        "Factors that differ: model.",
        "- dev-03 · Concise: baseline missing, candidate missing",
    ] {
        assert!(text.contains(line), "pair report lacks {line:?}:\n{text}");
    }
    let mut unfinished = ratings;
    unfinished.pop();
    assert!(
        report::pair_report(&key, &unfinished, false)
            .unwrap_err()
            .contains("not fully rated")
    );
}

// ------------------------------------------------------------------ end to end

#[tokio::test(start_paused = true)]
async fn an_unchanged_baseline_replays_the_same_report_every_time() {
    let development = set("development");
    let provider = Fake::echo();
    let records = run_grid(&provider, &development.tasks, DEADLINE, |_| {}).await;
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("echo");
    records::write_run(&run_dir, &manifest(&development, "none"), &records).unwrap();

    let run = records::open_run(&run_dir).unwrap();
    let mut needs = BTreeMap::new();
    let mut kept = BTreeMap::new();
    for slot in &run.reconciled.slots {
        let task = task(&development, &slot.task);
        let findings = check(task, slot.tone, &slot.answer().unwrap().text);
        *needs.entry(slot.tone.label()).or_insert(0) +=
            usize::from(findings.transform == Transform::NotTransformed);
        *kept.entry(slot.tone.label()).or_insert(0) +=
            usize::from(findings.transform == Transform::KeptFit);
        if task.fits(slot.tone) {
            assert!(
                findings.flags.is_empty(),
                "positive control flagged: {} {:?}",
                task.id,
                findings.flags
            );
        }
    }
    assert_eq!(needs["Concise"], 13);
    assert_eq!(kept["Concise"], 2);
    assert_eq!(needs["Friendly"], 14);
    assert_eq!(kept["Friendly"], 1);
    assert_eq!(needs["Formal"], 13);

    blind::write_blind(&run_dir, &run).unwrap();
    let first = report::run_report(&run, None, false).unwrap();
    let again = report::run_report(&records::open_run(&run_dir).unwrap(), None, false).unwrap();
    assert_eq!(first, again);
    assert!(first.contains("Concise | 15 | 15 | 0 | 0 | 0 | 0 | 0"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_local_run_refuses_to_start_without_an_installed_model() {
    let dir = tempfile::tempdir().unwrap();
    let args = crate::Args::parse(
        &[
            "--data".into(),
            dir.path().display().to_string(),
            "--runtime-dir".into(),
            dir.path().display().to_string(),
        ],
        &["data", "runtime-dir"],
        &[],
    )
    .unwrap();
    let Err(error) = crate::local::provider(&args).await else {
        panic!("local provider started without installed assets");
    };
    assert!(
        error.contains("never downloads") || error.contains("pin"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing was written or fetched"
    );
}
