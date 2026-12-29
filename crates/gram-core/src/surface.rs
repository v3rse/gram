use std::{
    borrow::Cow,
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use crate::{
    CorrectionError, DownloadError, ReviewCard, RewriteCard, RewriteError,
    platform::{FieldGeometry, PlatformError, ScreenRect},
};

const CAPSULE_WIDTH: f64 = 96.0;
const CAPSULE_HEIGHT: f64 = 22.0;
const CAPSULE_GAP: f64 = 2.0;
/// Gap for a capsule with an attached orb: the 20 px orb sits 1 px inside the 22 px
/// capsule, so a 4 px gap keeps its 4 px halo 1 px clear of the field above and below.
pub const CAPSULE_ORB_GAP: f64 = 4.0;
const CAPSULE_ORB_EXTRA_GAP: f64 = CAPSULE_ORB_GAP - CAPSULE_GAP;
/// Pixelated status orb square; multiple of the 2x2 grid pixels it draws.
pub const ORB_SIZE: f64 = 20.0;
/// Soft outer halo padded inside layers so it never clips at surface edges.
pub const ORB_HALO: f64 = 4.0;
/// Right-edge horizontal reserve when an orb centre sits on a card or capsule edge.
pub const ORB_RESERVE: f64 = ORB_SIZE / 2.0 + ORB_HALO;
/// What the capsule says when a field gave gram only part of its text.
const PARTIAL_CHECK: &str = "Only part of this field was checked";

/// Names one showing of a preview or Review card. The shell reports it back once that card
/// is on screen. The core uses that report to gate keys and button actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceFrame(u64);

impl SurfaceFrame {
    /// A frame no other card has used.
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for SurfaceFrame {
    fn default() -> Self {
        Self::new()
    }
}

/// What gram shows after a command or while a flow is running.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SurfaceState {
    #[default]
    Idle,
    Busy {
        placement: Option<SurfacePlacement>,
    },
    /// All changes must fit. Only a second Fix can apply the drawn batch.
    Peek {
        frame: SurfaceFrame,
        /// One inclusion flag per row, only for the Labs checklist.
        checked: Option<Vec<bool>>,
        changes: Vec<AppliedCorrection>,
        placement: SurfacePlacement,
        card: ChangeCard,
        hotkey: String,
        escape: bool,
        partial: bool,
    },
    /// The green capsule and its change list. `card` is `None` when the field
    /// is not placed or no room is left for the list.
    Applied {
        changes: Vec<AppliedCorrection>,
        /// Corrections the user skipped in Review. Always 0 after a Fix.
        skipped: usize,
        shown_at: Instant,
        placement: Option<SurfacePlacement>,
        card: Option<ChangeCard>,
        /// The adapter could read only part of the field, so the rest was not checked.
        partial: bool,
        /// The app applied a prefix of the guarded batch.
        interrupted: bool,
        /// The key that undoes these changes, as the platform labels it (`Ctrl+Z` / `Cmd+Z`).
        /// `None` while gram does not hold the undo key.
        undo_key: Option<String>,
    },
    /// Review shows one Correction at a time. The text changes only when the user accepts.
    Review {
        placement: SurfacePlacement,
        card: ReviewCard,
    },
    Rewrite {
        placement: SurfacePlacement,
        card: RewriteCard,
        streaming: bool,
    },
    Rewritten {
        shown_at: Instant,
        placement: SurfacePlacement,
        /// The key that undoes the rewrite, as the platform labels it (`Ctrl+Z` / `Cmd+Z`).
        /// `None` while gram does not hold that key.
        undo_key: Option<String>,
    },
    Notice {
        notice: Notice,
        placement: Option<SurfacePlacement>,
    },
    /// A failure shown as a capsule at the field edge. `hotkey` is the trigger label,
    /// when the platform knows it, so the capsule can say how to retry.
    Error {
        error: SurfaceError,
        hotkey: Option<String>,
        placement: Option<SurfacePlacement>,
    },
    /// Display only. The words are private to the renderer.
    Spelling {
        original: String,
        replacement: String,
        placement: SurfacePlacement,
    },
    /// Always-on found Corrections. Nothing was changed. Stays until the field loses focus,
    /// a later check is clean or the user triggers gram.
    ToFix {
        count: usize,
        /// The shortcut for the full check (Review when Fix only checks spelling).
        hotkey: String,
        shown_at: Instant,
        placement: Option<SurfacePlacement>,
    },
}

impl SurfaceState {
    pub fn label(&self) -> Option<Cow<'_, str>> {
        Some(match self {
            Self::Idle | Self::Busy { .. } => return None,
            Self::Peek {
                changes,
                checked,
                partial,
                ..
            } => {
                let suffix = if *partial { " · Partial check" } else { "" };
                let count = checked
                    .as_ref()
                    .map_or(changes.len(), |rows| rows.iter().filter(|&&on| on).count());
                format!("{count} to fix{suffix}").into()
            }
            Self::Applied {
                changes,
                partial,
                interrupted,
                skipped,
                ..
            } => {
                let mut label = format!("{} fixed", changes.len());
                if *skipped > 0 {
                    label.push_str(&format!(" · {skipped} skipped"));
                }
                if *interrupted {
                    label.push_str(" · Stopped early");
                }
                if *partial {
                    label.push_str(" · ");
                    label.push_str(PARTIAL_CHECK);
                }
                label.into()
            }
            Self::Review { card, .. } => format!("Review {}/{}", card.index + 1, card.total).into(),
            Self::Rewrite { card, .. } => match &card.kind {
                crate::CardKind::Offer(offer) => {
                    format!("Download {} to use Local AI", offer.name).into()
                }
                crate::CardKind::Downloading(_) => "Downloading the Local AI model".into(),
                crate::CardKind::Preview => "Rewrite".into(),
            },
            Self::Rewritten { .. } => "Rewritten".into(),
            Self::Spelling { .. } => "Spelling suggestion".into(),
            Self::ToFix { count, hotkey, .. } => format!("{count} to fix · {hotkey}").into(),
            Self::Notice { notice, .. } => match notice {
                Notice::TextChanged => PlatformError::Changed.message().into(),
                Notice::UndoSkipped => "Undo skipped. Text changed.".into(),
                Notice::UndoPartlyApplied => "Undo partly applied.".into(),
                Notice::UndoUnverified => "Undo could not be verified.".into(),
                Notice::NothingToFix => "Nothing to fix".into(),
                Notice::DownloadModel => "Download a model in Settings → Models".into(),
                Notice::ModelReady(trigger) => {
                    format!("Model ready. Run {} again.", trigger.name()).into()
                }
                Notice::NoPeekCard => "No room for preview. Try Review.".into(),
                Notice::NoReviewCard => "No room for the Review card".into(),
                Notice::ReviewKept { skipped, partial } => {
                    if *partial {
                        format!("No changes · {skipped} skipped · {PARTIAL_CHECK}").into()
                    } else {
                        format!("No changes · {skipped} skipped").into()
                    }
                }
                Notice::RewriteStopped => "Rewrite stopped. Use the editor’s Undo.".into(),
                Notice::NothingToRewrite => "Nothing to rewrite".into(),
                Notice::NoRewritePreview => "No room for the Rewrite card".into(),
                Notice::PartialCheck => PARTIAL_CHECK.into(),
                Notice::NoTextField => PlatformError::NoField.message().into(),
                Notice::OffIn(app) => format!("off in {app}").into(),
                Notice::Updated(hotkey) => {
                    format!("gram was updated. Press {hotkey} to finish").into()
                }
                Notice::UpdateFailed => "gram could not finish the update".into(),
                Notice::EnableTextAccess(app) => {
                    format!("Enable Text access for {app} in Settings → Help & Troubleshooting")
                        .into()
                }
                Notice::RestartApp(app) => format!("Restart {app} so gram can reach it").into(),
            },
            Self::Error { error, .. } => match error {
                SurfaceError::WriteRefused(_) => PlatformError::Changed.message().into(),
                SurfaceError::Platform(reason) => reason.message().into(),
                SurfaceError::Rewrite(reason) => reason.message().into(),
                SurfaceError::Download(reason) => reason.message().into(),
                SurfaceError::Correction(reason) => reason.message().into(),
            },
        })
    }

    /// The label a capsule draws on screen: the undo cue for an Apply or Rewrite, and the
    /// retry key for an error. `label()` stays cue-free so the CLI reply and the `surface:`
    /// log line carry only the outcome.
    pub fn capsule_label(&self) -> Option<Cow<'_, str>> {
        let label = self.label()?;
        Some(match self {
            Self::Peek { hotkey, escape, .. } => {
                let dismiss = if *escape { "Esc" } else { "type to dismiss" };
                format!("{label} · {hotkey} apply · {dismiss}").into()
            }
            Self::Error {
                hotkey: Some(hotkey),
                ..
            } => format!("{label} · {hotkey} retry").into(),
            Self::Applied {
                undo_key: Some(key),
                ..
            }
            | Self::Rewritten {
                undo_key: Some(key),
                ..
            } => format!("{label} · {key} undo").into(),
            _ => label,
        })
    }
}

/// Text for the change list. Debug output omits both passages.
#[derive(Clone, PartialEq, Eq)]
pub struct AppliedCorrection {
    pub before: String,
    pub after: String,
}

impl fmt::Debug for AppliedCorrection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AppliedCorrection")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    TextChanged,
    UndoSkipped,
    UndoPartlyApplied,
    /// An undo edit was sent, or may have been, and gram did not see the result.
    UndoUnverified,
    NothingToFix,
    DownloadModel,
    ModelReady(crate::Trigger),
    NoPeekCard,
    /// The field has no room for the Review card, so Review does not start.
    NoReviewCard,
    /// Review ended with every Correction skipped.
    ReviewKept {
        skipped: usize,
        partial: bool,
    },
    RewriteStopped,
    NothingToRewrite,
    NoRewritePreview,
    /// The adapter could read only part of the field (Chromium caps at about 4000 bytes)
    /// and that part held nothing to fix.
    PartialCheck,
    NoTextField,
    OffIn(String),
    /// The running add-on is not the version this gram was built with. Holds the key
    /// that runs Fix.
    Updated(String),
    /// The update could not be installed or gram could not restart. The old version is still active.
    UpdateFailed,
    /// The app is focused, but gram cannot read it until the user restarts that app.
    RestartApp(String),
    EnableTextAccess(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceError {
    Platform(PlatformError),
    WriteRefused(crate::logline::ReplaceReason),
    Correction(CorrectionError),
    Rewrite(RewriteError),
    Download(DownloadError),
}

/// The widest a card may be, in logical pixels.
pub const CARD_MAX_WIDTH: f64 = 380.0;
/// Transparent shadow padding on the left and right sides of a pop-up.
pub const SHADOW_MARGIN_SIDE: f64 = 12.0;
const CARD_ROW_HEIGHT: f64 = 24.0;
const CARD_PADDING: f64 = 8.0;
const CARD_GAP: f64 = 4.0;
/// Review's card: the from → to line, a line of context, the progress dots and the action buttons.
pub const REVIEW_CARD_HEIGHT: f64 = 126.0;
const INTERACTIVE_CARD_MIN_WIDTH: f64 = 188.0;

/// Surface bounds in the same logical screen coordinates as the field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfacePlacement {
    pub work_area: ScreenRect,
    /// Settings already shows the result of a Fix on its shortcut test field.
    pub inline_applied: bool,
    /// The pixelated status orb's square, shown while busy or attached to a card or result
    /// capsule. `None` when the field is too narrow or a card needs the orb reserve.
    pub orb: Option<ScreenRect>,
    pub capsule: ScreenRect,
    /// Where a card may open, from the capsule's side of the field.
    pub card_slot: CardSlot,
}

/// Room for a card. The card hangs from the capsule, on the side away from
/// the field. Its right edge normally lines up with the field's right edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardSlot {
    pub right: f64,
    /// The left bound of the usable area.
    pub left: f64,
    /// True when the capsule sits above the field, so the card opens upward.
    pub above: bool,
    /// The y edge the card starts from, next to the capsule.
    pub from_y: f64,
    /// The y edge the card must stay inside: the top or bottom of the usable area.
    pub limit_y: f64,
}

/// The change list opened from the capsule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChangeCard {
    /// Only a post-Fix card with an active single-edit Undo accepts these clicks.
    pub revert: Option<SurfaceFrame>,
    pub rect: ScreenRect,
    /// How many changes the card lists, from the first. The rest read "+N more".
    pub rows: usize,
    pub more: usize,
}

impl ChangeCard {
    /// Leave space for a 14 px check box or revert icon and its gap.
    pub fn interactive_column_width(width: f64) -> f64 {
        Self::column_width(width - 20.0)
    }

    /// Each half of a change row shares the space left after padding and the arrow.
    pub fn column_width(width: f64) -> f64 {
        (width - 2.0 * CARD_PADDING - 20.0) / 2.0
    }
}

impl CardSlot {
    /// Where Review's card goes, or `None` when the field has no room for it.
    pub(crate) fn review_rect(self) -> Option<ScreenRect> {
        let width = CARD_MAX_WIDTH.min(self.right - self.left);
        let room = (self.limit_y - self.from_y).abs() - CARD_GAP;
        if width < INTERACTIVE_CARD_MIN_WIDTH || room < REVIEW_CARD_HEIGHT {
            return None;
        }
        let y = if self.above {
            self.from_y - CARD_GAP - REVIEW_CARD_HEIGHT
        } else {
            self.from_y + CARD_GAP
        };
        Some(ScreenRect {
            x: self.right - width,
            y,
            width,
            height: REVIEW_CARD_HEIGHT,
        })
    }

    pub(crate) fn rewrite_rect(self) -> Option<ScreenRect> {
        let width = CARD_MAX_WIDTH.min(self.right - self.left);
        let height = (self.limit_y - self.from_y).abs() - CARD_GAP;
        if width < INTERACTIVE_CARD_MIN_WIDTH || height < crate::rewrite::MIN_CARD_HEIGHT {
            return None;
        }
        let y = if self.above {
            self.from_y - CARD_GAP - height
        } else {
            self.from_y + CARD_GAP
        };
        Some(ScreenRect {
            x: self.right - width,
            y,
            width,
            height,
        })
    }

    pub fn card_for(self, changes: usize) -> Option<ChangeCard> {
        let width = CARD_MAX_WIDTH.min(self.right - self.left);
        let room = (self.limit_y - self.from_y).abs() - CARD_GAP;
        // One row for a "+N more" line when not every change fits.
        let capacity = ((room - 2.0 * CARD_PADDING) / CARD_ROW_HEIGHT).floor();
        if changes == 0 || width <= 0.0 || capacity < 1.0 {
            return None;
        }
        let capacity = capacity as usize;
        if capacity == 1 && changes > 1 {
            return None;
        }
        let (rows, more) = if changes <= capacity {
            (changes, 0)
        } else {
            let rows = capacity - 1;
            (rows, changes - rows)
        };
        let lines = rows + usize::from(more > 0);
        let height = lines as f64 * CARD_ROW_HEIGHT + 2.0 * CARD_PADDING;
        let y = if self.above {
            self.from_y - CARD_GAP - height
        } else {
            self.from_y + CARD_GAP
        };
        Some(ChangeCard {
            revert: None,
            rect: ScreenRect {
                x: self.right - width,
                y,
                width,
                height,
            },
            rows,
            more,
        })
    }
}

impl SurfacePlacement {
    /// Give a Review card its minimum width when its anchor is near the left edge.
    pub(crate) fn for_review(mut self, geometry: FieldGeometry) -> Self {
        let min_right = self.card_slot.left + INTERACTIVE_CARD_MIN_WIDTH;
        // The shell draws Review flush with the capsule on the field side.
        let clears_anchor = |anchor: ScreenRect| {
            if self.card_slot.above {
                self.capsule.bottom() <= anchor.y
            } else {
                self.capsule.y >= anchor.bottom()
            }
        };
        if self.card_slot.right < min_right
            && min_right <= geometry.window.right().min(self.work_area.right())
            && geometry.bounds.or(geometry.caret).is_some()
            && geometry.visible_bounds.is_some_and(clears_anchor)
        {
            self.card_slot.right = min_right;
            self.orb = None;
        }
        self.for_card()
    }

    /// Omit the orb when its reserve alone would make a usable card too narrow.
    pub(crate) fn for_card(mut self) -> Self {
        let width = self.card_slot.right - self.card_slot.left;
        if (INTERACTIVE_CARD_MIN_WIDTH..INTERACTIVE_CARD_MIN_WIDTH + ORB_RESERVE).contains(&width) {
            self.orb = None;
        }
        self
    }

    /// Place Review's card with `ORB_RESERVE` on the right when an orb is attached: shift left
    /// first while staying inside `card_slot.left`, then narrow only past `left`.
    pub fn review_rect(self) -> Option<ScreenRect> {
        let rect = self.card_slot.review_rect()?;
        if self.orb.is_some() {
            fit_orb_card(self.card_slot, rect, INTERACTIVE_CARD_MIN_WIDTH)
        } else {
            Some(rect)
        }
    }

    /// Place Rewrite's card with `ORB_RESERVE` on the right when an orb is attached: shift left
    /// first while staying inside `card_slot.left`, then narrow only past `left`.
    pub fn rewrite_rect(self) -> Option<ScreenRect> {
        let rect = self.card_slot.rewrite_rect()?;
        if self.orb.is_some() {
            fit_orb_card(self.card_slot, rect, INTERACTIVE_CARD_MIN_WIDTH)
        } else {
            Some(rect)
        }
    }

    /// Adjust a card after attaching its right-edge orb, preserving minimum card width.
    pub fn reserve_orb_card(self, rect: ScreenRect, min_width: f64) -> Option<ScreenRect> {
        if self.orb.is_some() {
            fit_orb_card(self.card_slot, rect, min_width)
        } else {
            Some(rect)
        }
    }

    /// Place Applied's change card under (or over) the orb-spaced capsule.
    pub fn applied_card(self, changes: usize) -> Option<ChangeCard> {
        self.with_orb_capsule_width(self.capsule.width)
            .card_slot
            .card_for(changes)
    }

    pub(crate) fn for_undo_notice(mut self) -> Self {
        let right = self.capsule.right();
        self.capsule.width = 176.0_f64.min(right - self.card_slot.left);
        self.capsule.x = right - self.capsule.width;
        self.orb = None;
        self
    }

    /// Widen a capsule without an attached orb to the left, keeping its right edge, but not past
    /// the work area. The default width fits short labels; longer ones need more room.
    pub fn with_capsule_width(mut self, width: f64) -> Self {
        let capsule = &mut self.capsule;
        let width = width.clamp(capsule.width, self.work_area.width.max(capsule.width));
        let right = capsule.right();
        capsule.x = (right - width).max(self.work_area.x);
        // When the left edge hits the work area, keep the full width instead of
        // shrinking the capsule (which would cut a label like the undo cue).
        capsule.width = width.min(self.work_area.right() - capsule.x);
        self
    }

    /// Place an orb-attached capsule (`Applied`, `Rewritten`): widen it, shift it left by
    /// `ORB_RESERVE` so the half-outside orb and its halo stay inside today's right limit (clamping
    /// at `work_area.x` on the left and growing rightward), and increase the vertical field gap so
    /// the orb halo clears the field above and below. Falls back to `with_capsule_width` when
    /// there is no orb.
    pub fn with_orb_capsule_width(mut self, width: f64) -> Self {
        if self.orb.is_none() {
            return self.with_capsule_width(width);
        }
        let vertical_shift = if self.card_slot.above {
            -CAPSULE_ORB_EXTRA_GAP.min((self.capsule.y - self.work_area.y).max(0.0))
        } else {
            CAPSULE_ORB_EXTRA_GAP.min((self.work_area.bottom() - self.capsule.bottom()).max(0.0))
        };
        self.capsule.y += vertical_shift;
        self.card_slot.from_y += vertical_shift;

        let max_right = (self.work_area.right() - ORB_RESERVE).max(self.work_area.x);
        let max_width = (max_right - self.work_area.x).max(0.0);
        let min_width = self.capsule.width.min(max_width);
        let width = width.clamp(min_width, max_width);
        let target_right = (self.capsule.right() - ORB_RESERVE).clamp(self.work_area.x, max_right);
        let x = (target_right - width).max(self.work_area.x);
        self.capsule.x = x;
        self.capsule.width = width.min(max_right - x);

        if let Some(orb) = &mut self.orb {
            orb.x = self.capsule.right() - orb.width / 2.0;
            orb.y = self.capsule.y + (self.capsule.height - orb.height) / 2.0;
        }
        self
    }

    /// A notice with no field, centred on the bottom of `work_area`.
    pub fn for_work_area(work_area: ScreenRect) -> Option<Self> {
        Self::for_window_bottom(work_area, work_area)
    }

    pub(crate) fn for_window_bottom(window: ScreenRect, work_area: ScreenRect) -> Option<Self> {
        let usable = window.intersection(work_area)?;
        let bottom = usable.bottom() - CAPSULE_GAP;
        if bottom - CAPSULE_HEIGHT < work_area.y {
            return None;
        }
        let width = CAPSULE_WIDTH.min(usable.width);
        let capsule = ScreenRect {
            x: usable.x + (usable.width - width) / 2.0,
            y: bottom - CAPSULE_HEIGHT,
            width,
            height: CAPSULE_HEIGHT,
        };
        Some(Self {
            work_area,
            inline_applied: false,
            orb: None,
            capsule,
            // Notices carry no change list, so the slot has no room.
            card_slot: CardSlot {
                right: capsule.right(),
                left: usable.x,
                above: false,
                from_y: capsule.y,
                limit_y: capsule.y,
            },
        })
    }

    /// Place the surfaces for a located field.
    ///
    /// The field's visible bounds win. Without any bounds (Firefox) the caret
    /// is the anchor, and without a caret the bottom centre of the window.
    /// `visible_bounds` of `None` always means the field is out of sight, even
    /// when there is neither a bounds nor a caret to anchor to.
    ///
    /// A tall field (more than half the window's height) with a known caret
    /// anchors to the caret, so the surfaces stay near the text being edited.
    /// A field with no room beside it and no usable caret gets the window's
    /// bottom centre. Both may cover some of the field's own lines.
    pub fn for_field(geometry: FieldGeometry) -> Option<Self> {
        let usable = geometry.window.intersection(geometry.work_area)?;
        let visible = geometry.visible_bounds?;
        let place = |target| Self::beside(target, usable, geometry.work_area);
        if geometry.bounds.is_none() {
            return match geometry.caret {
                Some(_) => place(Target::Caret(visible.intersection(usable)?)),
                None => place(Target::WindowBottom),
            };
        }
        let field = visible.intersection(usable)?;
        // A narrow anchor inside the field must not squeeze the cards: they keep
        // the room the field itself would give them.
        let roomy = |mut placed: Self| {
            let right = (field.x + CARD_MAX_WIDTH).min(field.right());
            placed.card_slot.right = placed.card_slot.right.max(right);
            placed
        };
        let at_caret = || {
            let mut caret = geometry.caret?;
            // A caret may be reported with no width, which would intersect nothing.
            caret.width = caret.width.max(1.0);
            place(Target::Caret(caret.intersection(field)?)).map(roomy)
        };
        let beside_field = || place(Target::Field(field));
        let near = if field.height > usable.height / 2.0 {
            at_caret().or_else(beside_field)
        } else {
            beside_field().or_else(at_caret)
        };
        near.or_else(|| place(Target::WindowBottom).map(roomy))
    }

    /// Centre surfaces near a point and keep them above or below the anchor's
    /// full height. The card can use extra width when the point is at the left edge.
    pub fn near_point(anchor: ScreenRect, area: ScreenRect, work_area: ScreenRect) -> Option<Self> {
        let usable = area.intersection(work_area)?;
        let mut placed = Self::beside(
            Target::Caret(anchor.intersection(usable)?),
            usable,
            work_area,
        )?;
        placed.card_slot.right = placed
            .card_slot
            .right
            .max((usable.x + INTERACTIVE_CARD_MIN_WIDTH + ORB_RESERVE).min(usable.right()));
        Some(placed)
    }

    /// Place surfaces outside a field even when there is too little room for a card.
    pub fn outside_field(geometry: FieldGeometry) -> Option<Self> {
        let usable = geometry.window.intersection(geometry.work_area)?;
        let field = geometry.visible_bounds?.intersection(usable)?;
        Self::beside(Target::Field(field), usable, geometry.work_area)
    }

    fn beside(target: Target, usable: ScreenRect, work_area: ScreenRect) -> Option<Self> {
        const CAPSULE_INSET: f64 = 12.0;

        // The rectangle the surfaces stay outside of. At the window's bottom
        // centre it is the window's bottom edge, so they land just inside it.
        let (anchor, anchor_x) = match target {
            Target::Field(field) => (field, None),
            Target::Caret(caret) => (caret, Some(caret.x + caret.width / 2.0)),
            Target::WindowBottom => (
                ScreenRect {
                    y: usable.bottom(),
                    height: 0.0,
                    ..usable
                },
                Some(usable.x + usable.width / 2.0),
            ),
        };
        let above = anchor.y - usable.y;
        let below = usable.bottom() - anchor.bottom();
        if above.max(below) < CAPSULE_HEIGHT + CAPSULE_GAP {
            return None;
        }
        let top = above >= below;
        // Keep a surface of this width inside the usable area, centred on `x`.
        let centred = |x: f64, width: f64| ScreenRect {
            x: (x - width / 2.0).clamp(usable.x, (usable.right() - width).max(usable.x)),
            y: 0.0,
            width,
            height: 0.0,
        };
        let capsule_width = CAPSULE_WIDTH.min(usable.width);
        let capsule_x = match anchor_x {
            Some(x) => centred(x, capsule_width).x,
            None => (anchor.right() - CAPSULE_INSET - capsule_width).max(usable.x),
        };
        let capsule = ScreenRect {
            x: capsule_x,
            y: if top {
                anchor.y - CAPSULE_GAP - CAPSULE_HEIGHT
            } else {
                anchor.bottom() + CAPSULE_GAP
            },
            width: capsule_width,
            height: CAPSULE_HEIGHT,
        };
        // The orb hands off to the capsule, so centre it on the capsule's centre line
        // beside the field.
        let orb_y = if top {
            anchor.y - CAPSULE_GAP - CAPSULE_HEIGHT / 2.0 - ORB_SIZE / 2.0
        } else {
            anchor.bottom() + CAPSULE_GAP + CAPSULE_HEIGHT / 2.0 - ORB_SIZE / 2.0
        };
        let orb = match anchor_x {
            // A sliver of a window too narrow for the orb gets the capsule only.
            Some(x) => (usable.width >= ORB_SIZE).then(|| ScreenRect {
                x: centred(x, ORB_SIZE).x,
                y: orb_y,
                width: ORB_SIZE,
                height: ORB_SIZE,
            }),
            // A field too narrow for the orb gets the capsule only.
            None if anchor.width >= CAPSULE_INSET + ORB_SIZE => Some(ScreenRect {
                x: (anchor.right() - CAPSULE_INSET - ORB_SIZE).max(usable.x),
                y: orb_y,
                width: ORB_SIZE,
                height: ORB_SIZE,
            }),
            None => None,
        };
        let card_slot = CardSlot {
            // A field's card lines up with the field; with no field edge it
            // lines up with the capsule.
            right: match target {
                Target::Field(field) => field.right(),
                Target::Caret(_) | Target::WindowBottom => capsule.right(),
            },
            left: usable.x,
            above: top,
            from_y: if top { capsule.y } else { capsule.bottom() },
            limit_y: if top { usable.y } else { usable.bottom() },
        };
        Some(Self {
            work_area,
            inline_applied: false,
            orb,
            capsule,
            card_slot,
        })
    }
}

/// What the surfaces are placed against.
enum Target {
    Field(ScreenRect),
    Caret(ScreenRect),
    WindowBottom,
}

fn fit_orb_card(slot: CardSlot, rect: ScreenRect, min_width: f64) -> Option<ScreenRect> {
    let x = (rect.x - ORB_RESERVE).max(slot.left);
    let right = rect.right() - ORB_RESERVE;
    let width = right - x;
    (width >= min_width).then_some(ScreenRect { x, width, ..rect })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::FieldGeometry;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    fn geom(bounds: ScreenRect, window: ScreenRect, work_area: ScreenRect) -> FieldGeometry {
        FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window,
            work_area,
        }
    }

    #[test]
    fn orb_surfaces_clear_right_screen_edge_without_narrowing_when_room_exists() {
        let area = rect(0.0, 26.0, 800.0, 600.0);
        // Field flush with the right edge of the work area.
        let field = rect(200.0, 100.0, 600.0, 34.0);
        let placed = SurfacePlacement::for_field(geom(field, area, area)).unwrap();

        let review = placed.review_rect().unwrap();
        assert_eq!(review.width, CARD_MAX_WIDTH);
        assert_eq!(review.right(), field.right() - ORB_RESERVE);
        assert_eq!(review.right() + ORB_RESERVE, area.right());

        let rewrite = placed.rewrite_rect().unwrap();
        assert_eq!(rewrite.width, CARD_MAX_WIDTH);
        assert_eq!(rewrite.right(), area.right() - ORB_RESERVE);

        let applied = placed.with_orb_capsule_width(184.0);
        let orb = applied.orb.unwrap();
        assert_eq!(orb.x + orb.width / 2.0, applied.capsule.right());
        assert!(orb.right() + ORB_HALO <= placed.capsule.right());
        assert!(orb.right() + ORB_HALO <= area.right());
        assert!(orb.y - ORB_HALO > field.bottom());
    }

    #[test]
    fn left_clamped_surfaces_stay_inside_work_area_and_preserve_orb_clearance() {
        let area = rect(0.0, 26.0, 600.0, 400.0);
        let field = rect(0.0, 100.0, 120.0, 34.0);
        let placed = SurfacePlacement::for_field(geom(field, area, area)).unwrap();

        let applied = placed.with_orb_capsule_width(184.0);
        assert_eq!(applied.capsule.x, area.x);
        assert_eq!(applied.capsule.width, 184.0);
        let orb = applied.orb.unwrap();
        assert_eq!(orb.x + orb.width / 2.0, applied.capsule.right());
        assert!(orb.right() + ORB_HALO <= area.right());

        // Tall field starting at the left work-area edge with caret near the left edge: card
        // clamps at `left` (`0.0`) and narrows on the right so orb + halo never pass `card_slot.right`.
        let tall = rect(0.0, 40.0, 560.0, 340.0);
        let caret_left = SurfacePlacement::for_field(FieldGeometry {
            bounds: Some(tall),
            visible_bounds: Some(tall),
            caret: Some(rect(16.0, 180.0, 2.0, 18.0)),
            window: area,
            work_area: area,
        })
        .unwrap();
        let review = caret_left.review_rect().unwrap();
        assert_eq!(review.x, area.x);
        assert_eq!(review.width, CARD_MAX_WIDTH - ORB_RESERVE);
        assert_eq!(review.right() + ORB_RESERVE, caret_left.card_slot.right);
    }

    #[test]
    fn above_field_attached_orb_capsule_clears_field_with_its_halo() {
        let area = rect(0.0, 0.0, 800.0, 400.0);
        let field = rect(100.0, 300.0, 500.0, 34.0);
        let placed = SurfacePlacement::for_field(geom(field, area, area)).unwrap();
        assert!(placed.card_slot.above);

        let applied = placed.with_orb_capsule_width(184.0);
        let orb = applied.orb.unwrap();
        assert_eq!(applied.capsule.bottom(), field.y - CAPSULE_ORB_GAP);
        assert!(orb.bottom() + ORB_HALO < field.y);

        let card = placed.applied_card(1).unwrap();
        assert!(card.rect.bottom() < orb.y - ORB_HALO);
    }

    #[test]
    fn narrow_work_area_preserves_card_width_and_omits_orb_when_needed() {
        // 210 px work area has no room to shift left, so the 210 px card narrows to 196 (>= 188).
        let snug = rect(0.0, 0.0, 210.0, 400.0);
        let field_snug = rect(0.0, 100.0, 210.0, 34.0);
        let placed_snug = SurfacePlacement::for_field(geom(field_snug, snug, snug)).unwrap();
        let review = placed_snug.review_rect().unwrap();
        assert_eq!(review.x, 0.0);
        assert_eq!(review.width, 210.0 - ORB_RESERVE);
        assert_eq!(review.right() + ORB_RESERVE, snug.right());

        // At 200 px the card fits without its orb reserve.
        let tiny = rect(0.0, 0.0, 200.0, 400.0);
        let field_tiny = rect(0.0, 100.0, 200.0, 34.0);
        let placed_tiny = SurfacePlacement::for_field(geom(field_tiny, tiny, tiny)).unwrap();
        assert!(placed_tiny.for_card().review_rect().is_some());
        assert!(placed_tiny.for_card().rewrite_rect().is_some());

        // Capsule with attached orb clamps width to `tiny.width - ORB_RESERVE` so orb + halo fit.
        let wide_applied = placed_tiny.with_orb_capsule_width(300.0);
        let orb = wide_applied.orb.unwrap();
        assert_eq!(wide_applied.capsule.x, 0.0);
        assert_eq!(wide_applied.capsule.width, tiny.width - ORB_RESERVE);
        assert_eq!(orb.right() + ORB_HALO, tiny.right());
    }

    #[test]
    fn card_reserve_fallback_covers_edges_and_narrow_fields() {
        let area = rect(0.0, 0.0, 900.0, 600.0);
        for y in [100.0, 470.0] {
            for right in 180..=210 {
                for width in [24.0, 120.0] {
                    let field = rect(right as f64 - width, y, width, 24.0);
                    let original = SurfacePlacement::for_field(geom(field, area, area)).unwrap();
                    let placed = original.for_card();
                    for (before, after) in [
                        (original.review_rect(), placed.review_rect()),
                        (original.rewrite_rect(), placed.rewrite_rect()),
                    ] {
                        assert_eq!(
                            after.is_some(),
                            right >= 188,
                            "right={right}, width={width}"
                        );
                        if before.is_some() {
                            assert_eq!(before, after);
                            assert_eq!(original, placed);
                        }
                        if let Some(card) = after {
                            assert!(
                                card.width >= INTERACTIVE_CARD_MIN_WIDTH
                                    && card.x >= area.x
                                    && card.right() <= area.right()
                            );
                            assert!(card.bottom() <= field.y || card.y >= field.bottom());
                        }
                    }
                    if original.orb.is_some()
                        && original.review_rect().is_none()
                        && original.card_slot.review_rect().is_some()
                    {
                        assert!(placed.orb.is_none());
                        assert!(placed.review_rect().is_some() && placed.rewrite_rect().is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn surfaces_without_attached_orb_keep_exact_baseline_geometry() {
        let area = rect(0.0, 26.0, 800.0, 600.0);
        let field = rect(140.0, 100.0, 620.0, 34.0);
        let placed = SurfacePlacement::for_field(geom(field, area, area)).unwrap();

        // Always-on "2 to fix" / Error / Notice capsules keep the 2 px field gap and field.right()-12 anchor.
        assert_eq!(placed.capsule, rect(652.0, 136.0, 96.0, 22.0));
        let wide_no_orb = SurfacePlacement {
            orb: None,
            ..placed.with_capsule_width(214.0)
        };
        assert_eq!(wide_no_orb.capsule, rect(534.0, 136.0, 214.0, 22.0));
        assert_eq!(wide_no_orb.capsule.right(), placed.capsule.right());
        assert_eq!(wide_no_orb.orb, None);
    }
}
