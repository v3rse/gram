use std::{
    fmt,
    ops::Range,
    time::{Duration, Instant},
};

use futures::stream::BoxStream;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::{
    PlatformAdapter, SurfaceError, SurfaceFrame, Trigger,
    platform::{FieldId, PlatformError, ScreenRect, TextSnapshot},
};

pub(crate) const INPUT_LIMIT: usize = 4000;
pub(crate) const OUTPUT_LIMIT: usize = 16_000;
pub(crate) const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
pub(crate) const PREVIEW_LEASE: Duration = Duration::from_secs(60);
pub(crate) const MIN_CARD_HEIGHT: f64 = 94.0;
const CHROME_HEIGHT: f64 = 76.0;
/// Top inset, progress bar, optional key hints and buttons.
const CONSENT_CHROME_HEIGHT: f64 = 54.0;
const ROW_HEIGHT: f64 = 18.0;
const TEXT_INSET: f64 = 12.0;
const COLUMN_WIDTH: f64 = 10.0;

/// The fixed styles a writer can cycle through in Rewrite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Concise,
    Friendly,
    Formal,
}

impl Tone {
    pub const ALL: [Self; 3] = [Self::Concise, Self::Friendly, Self::Formal];

    pub fn label(self) -> &'static str {
        match self {
            Self::Concise => "Concise",
            Self::Friendly => "Friendly",
            Self::Formal => "Formal",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Concise => Self::Friendly,
            Self::Friendly => Self::Formal,
            Self::Formal => Self::Concise,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewriteError {
    Unavailable,
    Timeout,
    Auth,
    KeyStore(PlatformError),
    RateLimited,
    BadOutput,
}

impl RewriteError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            #[cfg(feature = "local-only")]
            Self::Unavailable | Self::Auth | Self::KeyStore(_) => "Local model unavailable",
            #[cfg(not(feature = "local-only"))]
            Self::Unavailable => "Rewrite provider unavailable",
            Self::Timeout => "Rewrite timed out",
            #[cfg(not(feature = "local-only"))]
            Self::Auth => "Rewrite authentication failed",
            #[cfg(not(feature = "local-only"))]
            Self::KeyStore(error) => error.message(),
            Self::RateLimited => "Rewrite rate-limited",
            Self::BadOutput => "Rewrite returned invalid text",
        }
    }
}

pub type RewriteStream<'a> = BoxStream<'a, Result<String, RewriteError>>;

/// Something a Provider must fetch before it can rewrite, such as the local model. The card
/// asks the user before anything downloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadOffer {
    /// The model's name, as the card shows it.
    pub name: String,
    /// Everything the download fetches, in bytes.
    pub bytes: u64,
}

/// How much of a download has arrived, and how much is expected in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadError {
    /// The network, the disk or the archive failed.
    Failed,
    /// A file arrived but its SHA-256 is not the pinned one. The file is discarded.
    Mismatch,
    /// The user cancelled the download (e.g. from Settings while a Rewrite toast was attached).
    Cancelled,
}

impl DownloadError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Failed => "Model download failed",
            Self::Mismatch => "Model download failed its SHA-256 check",
            Self::Cancelled => "Model download cancelled",
        }
    }
}

/// Progress of a download. When the stream ends without an error, every file is in place and
/// checked. Dropping it cancels the download and removes any partial file.
pub type DownloadStream<'a> = BoxStream<'a, Result<DownloadProgress, DownloadError>>;

/// Produces chunks of rewritten text for one passage. Dropping the stream
/// cancels the request, including a request still waiting for its first chunk.
pub trait Rewriter: Send + Sync {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_>;

    /// Missing local files for this action. Corrections can use Local AI even when
    /// Rewrite uses a remote Provider. Looking up the offer never starts a download.
    fn download_offer(&self, _trigger: Trigger) -> Option<DownloadOffer> {
        None
    }

    /// Fetch only the files on the offer the user saw.
    fn download(&self, _trigger: Trigger, _offer: &DownloadOffer) -> DownloadStream<'_> {
        Box::pin(futures::stream::empty())
    }

    /// Progress of an in-flight background model download, if one is already running.
    /// When `Some`, a local action attaches directly to the running download
    /// instead of asking for download consent again.
    fn download_progress(&self) -> Option<DownloadProgress> {
        None
    }

    /// Explicitly cancel an in-flight model download (for example, when the user
    /// presses Escape on the download card). Focusing away only drops the stream
    /// subscription so the background download can keep running.
    fn cancel_download(&self) {}
}

/// What the Rewrite card is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardKind {
    /// The Provider's output, page by page.
    Preview,
    /// Asks whether to download.
    Offer(DownloadOffer),
    Downloading(DownloadProgress),
}

/// An explicit click on a Rewrite card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewriteAction {
    SelectTone(Tone),
    Accept,
    NextPage,
    Dismiss,
    Download,
}

/// The text and controls displayed by the Rewrite card.
#[derive(Clone, PartialEq)]
pub struct RewriteCard {
    pub frame: SurfaceFrame,
    pub kind: CardKind,
    pub rect: ScreenRect,
    pub text: String,
    pub page: usize,
    pub pages: usize,
    pub tone: Tone,
    pub capped: bool,
    pub catches_keys: bool,
}

impl fmt::Debug for RewriteCard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RewriteCard")
            .field("kind", &self.kind)
            .field("rect", &self.rect)
            .field("page", &self.page)
            .field("pages", &self.pages)
            .field("tone", &self.tone)
            .field("capped", &self.capped)
            .field("catches_keys", &self.catches_keys)
            .finish_non_exhaustive()
    }
}

pub(crate) struct RewriteInput {
    pub field: FieldId,
    pub snapshot: TextSnapshot,
    pub range: Range<usize>,
    /// Plain text for the Provider and Undo. Keep the snapshot in editor coordinates.
    pub passage: String,
    pub capped: bool,
    pub catches_keys: bool,
}

impl RewriteInput {
    pub async fn from_snapshot(
        platform: &impl PlatformAdapter,
        field: FieldId,
        snapshot: TextSnapshot,
    ) -> Result<Self, SurfaceError> {
        let mut range = snapshot
            .selection
            .clone()
            .filter(|range| !range.is_empty())
            .unwrap_or(0..snapshot.text.len());
        let passage = snapshot
            .text
            .get(range.clone())
            .ok_or(SurfaceError::Platform(PlatformError::InvalidRange))?;
        let source = &passage[..passage.floor_char_boundary(INPUT_LIMIT.min(passage.len()))];
        let gaps = if source.contains('\n') {
            platform
                .rewrite_blank_lines(
                    &field,
                    &snapshot.text,
                    range.start..range.start + source.len(),
                )
                .await
                .map_err(SurfaceError::Platform)?
        } else {
            Vec::new()
        };
        let (plain, consumed) = plain_passage(source, &gaps);
        let capped = snapshot.truncated || consumed < passage.len();
        range.end = range.start + consumed;
        let catches_keys = platform.can_catch_keys(&field).await.unwrap_or(false);
        Ok(Self {
            field,
            snapshot,
            range,
            passage: plain,
            capped,
            catches_keys,
        })
    }
}

// Count extra breaks against the Provider limit without shifting the edit's end
// into the next character or leaving half a paragraph boundary at the cut.
fn plain_passage(source: &str, gaps: &[usize]) -> (String, usize) {
    let mut plain = String::with_capacity(source.len());
    let mut start = 0;
    let mut end = source.len();
    for (added, &at) in gaps.iter().enumerate() {
        if at >= end {
            break;
        }
        end = source.floor_char_boundary(end.min(INPUT_LIMIT - added - 1));
        if end <= at + 1 || source[at + 1..end].trim().is_empty() {
            end = at;
            break;
        }
        plain.push_str(&source[start..=at]);
        plain.push('\n');
        start = at + 1;
    }
    plain.push_str(&source[start..end]);
    (plain, end)
}

pub(crate) struct RewriteDraft<'a> {
    pub input: RewriteInput,
    pub rect: ScreenRect,
    pub above: bool,
    pub output: String,
    pub stream: Option<RewriteStream<'a>>,
    pub deadline: Instant,
    pub visible: bool,
    pages: Vec<String>,
    page: usize,
    frame: SurfaceFrame,
    streaming_frame: Option<SurfaceFrame>,
    drawn: bool,
}

impl<'a> RewriteDraft<'a> {
    pub fn new(
        input: RewriteInput,
        rect: ScreenRect,
        above: bool,
        stream: RewriteStream<'a>,
        deadline: Instant,
    ) -> Self {
        Self {
            input,
            rect,
            above,
            output: String::new(),
            stream: Some(stream),
            deadline,
            visible: false,
            pages: vec![String::new()],
            page: 0,
            frame: SurfaceFrame::new(),
            streaming_frame: None,
            drawn: false,
        }
    }

    /// Start over from the same passage with a new request.
    pub fn restart(&mut self, stream: RewriteStream<'a>, deadline: Instant) {
        self.output.clear();
        self.pages = vec![String::new()];
        self.page = 0;
        self.stream = Some(stream);
        self.deadline = deadline;
        self.await_draw();
    }

    pub fn append(&mut self, chunk: &str) -> Result<(), RewriteError> {
        if chunk.len() > OUTPUT_LIMIT - self.output.len() || chunk.contains('\0') {
            return Err(RewriteError::BadOutput);
        }
        self.output.push_str(chunk);
        self.paginate();
        self.page = self.pages.len() - 1;
        Ok(())
    }

    fn paginate(&mut self) {
        let columns = card_columns(self.rect);
        let rows = card_rows(self.rect, CHROME_HEIGHT);
        self.pages = preview_lines(&self.output, columns)
            .chunks(rows)
            .map(|lines| lines.join("\n"))
            .collect();
    }

    pub fn complete(&mut self, deadline: Instant) -> Result<(), RewriteError> {
        if self.output.trim().is_empty() {
            return Err(RewriteError::BadOutput);
        }
        self.output = crate::llm_correction::rewrite_quotes(
            &self.input.passage,
            std::mem::take(&mut self.output),
        );
        if self.output.len() > OUTPUT_LIMIT {
            return Err(RewriteError::BadOutput);
        }
        self.paginate();
        self.stream = None;
        self.deadline = deadline;
        self.page = 0;
        self.streaming_frame = Some(self.frame);
        self.await_draw();
        Ok(())
    }

    fn await_draw(&mut self) {
        self.frame = SurfaceFrame::new();
        self.drawn = false;
    }

    pub fn confirm_draw(&mut self, frame: SurfaceFrame) {
        // The picker can already be on screen when completion overtakes
        // its draw report. Only the current page can authorize acceptance.
        if self.streaming_frame == Some(frame) {
            self.visible = true;
        }
        if self.frame == frame {
            self.visible = true;
            self.drawn = true;
        }
    }

    pub fn matches_drawn_card(&self, frame: SurfaceFrame, now: Instant) -> bool {
        self.drawn && self.frame == frame && now < self.deadline
    }

    pub fn use_pointer_controls(&mut self) {
        // A failed attempt applies to this frame. The next Tone or completed
        // preview can try again if the field originally supported capture.
        self.await_draw();
    }

    pub fn is_ready(&self) -> bool {
        self.stream.is_none()
    }

    pub fn can_accept(&self, now: Instant) -> bool {
        self.is_ready() && self.drawn && self.page + 1 == self.pages.len() && now < self.deadline
    }

    pub fn next_page(&mut self, now: Instant) -> bool {
        if self.is_ready() && self.drawn && self.pages.len() > 1 && now < self.deadline {
            self.page = (self.page + 1) % self.pages.len();
            self.await_draw();
            return true;
        }
        false
    }

    pub fn keys(&self) -> &'static [crate::CaughtKey] {
        use crate::CaughtKey::{Enter, Escape, ShiftEnter, Tab};
        if self.is_ready() && self.pages.len() > 1 {
            &[Enter, Tab, Escape, ShiftEnter]
        } else {
            &[Enter, Tab, Escape]
        }
    }

    pub fn card(&self, tone: Tone) -> RewriteCard {
        let text = &self.pages[self.page];
        let lines = if self.pages.len() > 1 {
            card_rows(self.rect, CHROME_HEIGHT)
        } else {
            text.split('\n').count()
        };
        let rect = card_rect(
            self.rect,
            self.above,
            CHROME_HEIGHT + lines as f64 * ROW_HEIGHT,
        );
        RewriteCard {
            frame: self.frame,
            kind: CardKind::Preview,
            rect,
            text: text.clone(),
            page: self.page + 1,
            pages: self.pages.len(),
            tone,
            capped: self.input.capped,
            catches_keys: self.input.catches_keys,
        }
    }
}

/// Only Rewrite needs the original passage for a preview. A Correction prompt
/// never retains text or applies a delayed edit after a long download.
pub(crate) struct DownloadPrompt<'a> {
    pub field: FieldId,
    pub catches_keys: bool,
    pub rewrite: Option<RewriteInput>,
    pub rect: ScreenRect,
    pub above: bool,
    pub offer: DownloadOffer,
    pub download: Option<DownloadStream<'a>>,
    progress: DownloadProgress,
    frame: SurfaceFrame,
    drawn: bool,
    /// When the asking card fades and gives the keys back.
    pub deadline: Instant,
}

impl<'a> DownloadPrompt<'a> {
    pub fn new(
        field: FieldId,
        catches_keys: bool,
        rect: ScreenRect,
        above: bool,
        offer: DownloadOffer,
        deadline: Instant,
    ) -> Self {
        let progress = DownloadProgress {
            done: 0,
            total: offer.bytes,
        };
        Self {
            field,
            catches_keys,
            rewrite: None,
            rect,
            above,
            offer,
            download: None,
            progress,
            frame: SurfaceFrame::new(),
            drawn: false,
            deadline,
        }
    }

    pub fn confirm_draw(&mut self, frame: SurfaceFrame) {
        self.drawn |= self.frame == frame;
    }

    pub fn matches_drawn_card(&self, frame: SurfaceFrame, now: Instant) -> bool {
        self.drawn && self.frame == frame && (self.is_downloading() || now < self.deadline)
    }

    /// Consent counts only once the offer was drawn and before the lease expires.
    pub fn can_start(&self, now: Instant) -> bool {
        self.drawn && self.download.is_none() && now < self.deadline
    }

    pub fn is_downloading(&self) -> bool {
        self.download.is_some()
    }

    pub fn start(&mut self, download: DownloadStream<'a>) {
        self.download = Some(download);
        self.progress.done = 0;
        // The progress card has its own Cancel button. A queued offer action cannot answer it.
        self.await_draw();
    }

    pub fn use_pointer_controls(&mut self) {
        self.catches_keys = false;
        // The preview requests its own capture after the download.
        self.await_draw();
    }

    fn await_draw(&mut self) {
        self.frame = SurfaceFrame::new();
        self.drawn = false;
    }

    /// Record progress. Returns true when the card needs to be drawn again.
    pub fn record(&mut self, progress: DownloadProgress) -> bool {
        let percent = |progress: DownloadProgress| progress.done * 100 / progress.total.max(1);
        let changed = percent(progress) != percent(self.progress);
        self.progress = progress;
        changed
    }

    pub fn keys(&self) -> &'static [crate::CaughtKey] {
        use crate::CaughtKey::{Enter, Escape};
        if self.is_downloading() {
            &[Escape]
        } else {
            &[Enter, Escape]
        }
    }

    pub fn card(&self, tone: Tone) -> RewriteCard {
        let message = if self.is_downloading() {
            let percent = self.progress.done * 100 / self.progress.total.max(1);
            if self.catches_keys {
                format!("Downloading {}… {percent}%", self.offer.name)
            } else {
                format!("{}\nDownloading {percent}%", self.offer.name)
            }
        } else if !self.catches_keys {
            format!(
                "{}\nAbout {} MB",
                self.offer.name,
                self.offer.bytes.div_ceil(1_000_000),
            )
        } else {
            format!(
                "Download {} (about {} MB) to use Local AI on this computer?{}",
                self.offer.name,
                self.offer.bytes.div_ceil(1_000_000),
                if cfg!(feature = "local-only") {
                    ""
                } else {
                    " Or choose another Provider in Settings → Models."
                },
            )
        };
        let columns = card_columns(self.rect);
        let chrome = CONSENT_CHROME_HEIGHT;
        let room = card_rows(self.rect, chrome);
        let mut lines = preview_lines(&message, columns);
        lines.truncate(room);
        let rect = card_rect(
            self.rect,
            self.above,
            chrome + lines.len() as f64 * ROW_HEIGHT,
        );
        RewriteCard {
            frame: self.frame,
            kind: if self.is_downloading() {
                CardKind::Downloading(self.progress)
            } else {
                CardKind::Offer(self.offer.clone())
            },
            rect,
            text: lines.join("\n"),
            page: 1,
            pages: 1,
            tone,
            capped: false,
            catches_keys: self.catches_keys,
        }
    }
}

fn card_columns(rect: ScreenRect) -> usize {
    (((rect.width - 2.0 * TEXT_INSET) / COLUMN_WIDTH) as usize).max(1)
}

fn card_rows(rect: ScreenRect, chrome_height: f64) -> usize {
    (((rect.height - chrome_height) / ROW_HEIGHT) as usize).max(1)
}

fn card_rect(slot: ScreenRect, above: bool, height: f64) -> ScreenRect {
    let height = height.min(slot.height);
    ScreenRect {
        y: if above {
            slot.bottom() - height
        } else {
            slot.y
        },
        height,
        ..slot
    }
}

/// Wrap by grapheme boundaries so a page can show a long word, URL or Unicode
/// text in the same fixed-width card. Wrapping never changes the text written to the field.
fn preview_lines(output: &str, columns: usize) -> Vec<String> {
    let output = output
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ");
    let mut lines = Vec::new();
    for mut rest in output.split('\n') {
        loop {
            let mut cells = 0;
            let mut last_space = None;
            let mut end = rest.len();
            for (offset, cluster) in rest.grapheme_indices(true) {
                cells += cluster.width().max(1);
                if cells > columns && offset > 0 {
                    end = last_space.unwrap_or(offset);
                    break;
                }
                if cluster == " " {
                    last_space = Some(offset + 1);
                }
            }
            lines.push(rest[..end].to_owned());
            if end == rest.len() {
                break;
            }
            rest = &rest[end..];
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use futures::{StreamExt, stream};

    use super::*;

    #[test]
    fn rewrite_accounts_for_blank_lines_in_the_byte_limit_and_original_range() {
        let source = format!("a\nb\nc{}😀", "d".repeat(INPUT_LIMIT - 9));
        let (plain, end) = plain_passage(&source, &[1, 3]);
        assert_eq!(end, INPUT_LIMIT - 4);
        assert_eq!(&source[end..], "😀");
        assert_eq!(plain, source[..end].replace('\n', "\n\n"));

        // The break and next character must fit together.
        let prefix = "a".repeat(INPUT_LIMIT - 5);
        let source = format!("{prefix}\n😀");
        assert_eq!(
            plain_passage(&source, &[prefix.len()]),
            (prefix, INPUT_LIMIT - 5)
        );
    }

    #[test]
    fn a_short_or_narrow_card_slot_never_panics_and_keeps_one_row() {
        let tiny = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 20.0,
            height: 80.0,
        };
        let input = RewriteInput {
            field: FieldId("f".into()),
            snapshot: TextSnapshot {
                text: "hello".into(),
                start: 0,
                selection: None,
                caret: None,
                truncated: false,
            },
            range: 0..5,
            passage: "hello".into(),
            capped: false,
            catches_keys: true,
        };
        let mut draft = RewriteDraft::new(
            input,
            tiny,
            false,
            stream::pending().boxed(),
            Instant::now(),
        );
        draft.append("hello world").unwrap();
        let card = draft.card(Tone::Concise);
        assert!(card.pages >= 1);
        assert!(card.rect.height <= tiny.height);
    }
}
