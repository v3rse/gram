//! Platform-independent flows and interfaces for gram.

mod always_on;
mod clock;
mod command;
mod correction;
mod correction_run;
mod english;
pub mod feedback;
mod flow_log;
mod focus;
mod folder_lock;
mod hotkey;
mod live_spelling;
mod llm_correction;
mod local_model;
pub mod logline;
mod onboarding;
mod pipeline;
pub mod platform;
mod protected;
mod review;
mod rewrite;
#[cfg(not(feature = "local-only"))]
mod secrets;
pub mod setup;
mod setup_page;
mod sound;
mod spelling_hint;
mod surface;
pub mod telemetry;
#[cfg(feature = "testing")]
pub mod testing;
mod text;
mod update;

pub use always_on::Pause;
pub use clock::Clock;
pub use command::{
    Command, Config, Core, DEFAULT_BLOCKLIST, SurfaceTheme, TextFix, TextUndo, TriggerRoute,
    app_ids_match, apply_corrections_to_text, fix_text, friendly_app_name, known_app_name,
};
pub use correction::{
    CORRECTION_INSTRUCTIONS, Correction, CorrectionEngine, CorrectionError, CorrectionPart,
    CorrectionRequest, CorrectionStream, Corrector, PartStream, PassageStart,
};
pub use correction_run::CORRECTION_DEADLINE;
pub use folder_lock::{ParentLock, lock_parent};
pub use hotkey::{
    Chord, ChordError, HotkeyOverrides, HotkeyPolicy, HotkeySource, Hotkeys, HotkeysError,
};
pub use live_spelling::{LiveOffer, LiveRequest, LiveSpelling};
pub use llm_correction::{Passage, SentenceRequest, diff_llm_corrections};
pub use local_model::LocalModelTier;
pub use onboarding::{OnboardingFlow, OnboardingStep, PracticePhase, PracticeState};
pub use pipeline::{CorrectionPipeline, Dictionary};
pub use platform::{CaughtKey, Invalidation, PlatformAdapter, ReplaceOutcome, Trigger};
pub use protected::is_protectable_word;
pub use review::{ReviewAction, ReviewCard, ReviewContext, ReviewKeys, ReviewMark, review_steps};
pub use rewrite::{
    CardKind, DownloadError, DownloadOffer, DownloadProgress, DownloadStream, RewriteAction,
    RewriteCard, RewriteError, RewriteStream, Rewriter, Tone,
};
#[cfg(not(feature = "local-only"))]
pub use secrets::{
    ApiKeys, FILE_WARNING, KEYRING_STORED, KeyPlace, KeyReport, KeyedProvider, NO_PASSWORD_NOTE,
    SecretError, prefer_env,
};
pub use setup::{SetupMode, SetupReport, StepReport, reset_setup, run_setup};
pub use setup_page::{
    AppRestart, DesktopSetupApp, DesktopSetupChange, PRACTICE_FIXED, PRACTICE_TEXT,
    SETUP_SHORTCUT_PRACTICE_FIELD, SetupGuide, SetupView, compose,
};
pub use sound::Sound;
pub use surface::{
    AppliedCorrection, CAPSULE_ORB_GAP, CARD_MAX_WIDTH, CardSlot, ChangeCard, Notice, ORB_HALO,
    ORB_RESERVE, ORB_SIZE, REVIEW_CARD_HEIGHT, SHADOW_MARGIN_SIDE, SurfaceError, SurfaceFrame,
    SurfacePlacement, SurfaceState,
};
pub use update::{
    AnnouncedRelease, CHECK_INTERVAL, Manifest, ReleaseError, SIGNING_DOMAIN, UpdateFeed,
    UpdateReport, file_sha256, is_newer, manifest_bytes, reader_sha256, target_name,
    verify_manifest, verify_signature, version_name,
};
