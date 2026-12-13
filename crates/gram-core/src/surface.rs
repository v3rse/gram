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
/// What the capsule says when a field gave gram only part of its text.
const PARTIAL_CHECK: &str = "Only part of this field was checked";

/// Names one showing of a Review or Rewrite card. The shell reports it back once that card
/// is on screen, and only then does the core catch the card's answer keys.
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
    /// Always-on found Corrections. Nothing was changed. Stays until the field loses focus,
    /// a later check is clean or the user triggers gram.
    ToFix {
        count: usize,
        /// The key that runs Fix, as the platform labels it.
        hotkey: String,
        shown_at: Instant,
        placement: Option<SurfacePlacement>,
    },
}

impl SurfaceState {
    pub fn label(&self) -> Option<Cow<'_, str>> {
        Some(match self {
            Self::Idle | Self::Busy { .. } => return None,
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
            Self::Rewrite { .. } => "Rewrite".into(),
            Self::Rewritten { .. } => "Rewritten".into(),
            Self::ToFix { count, hotkey, .. } => format!("{count} to fix · {hotkey}").into(),
            Self::Notice { notice, .. } => match notice {
                Notice::TextChanged => PlatformError::Changed.message().into(),
                Notice::UndoSkipped => "Undo skipped. Text changed.".into(),
                Notice::UndoPartlyApplied => "Undo partly applied.".into(),
                Notice::UndoUnverified => "Undo could not be verified.".into(),
                Notice::NothingToFix => "Nothing to fix".into(),
                Notice::NoReviewCard => "No room for the Review card".into(),
                Notice::ReviewKept { skipped, partial } => {
                    if *partial {
                        format!("No changes · {skipped} skipped · {PARTIAL_CHECK}").into()
                    } else {
                        format!("No changes · {skipped} skipped").into()
                    }
                }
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
                    format!("Enable Text access for {app} in Settings → Setup").into()
                }
                Notice::RestartApp(app) => format!("Restart {app} so gram can reach it").into(),
            },
            Self::Error { error, .. } => match error {
                SurfaceError::Platform(reason) => reason.message().into(),
                SurfaceError::Rewrite(reason) => reason.message().into(),
                SurfaceError::Download(reason) => reason.message().into(),
                SurfaceError::Correction(CorrectionError::Unavailable) => {
                    "Correction engine unavailable".into()
                }
                SurfaceError::Correction(CorrectionError::RateLimited) => {
                    "Correction rate-limited".into()
                }
                SurfaceError::Correction(CorrectionError::InvalidOutput) => {
                    "Correction engine returned invalid edits".into()
                }
                SurfaceError::Correction(CorrectionError::Timeout) => "Correction timed out".into(),
            },
        })
    }

    /// The label a capsule draws on screen: the undo cue for an Apply or Rewrite, and the
    /// retry key for an error. `label()` stays cue-free so the CLI reply and the `surface:`
    /// log line carry only the outcome.
    pub fn capsule_label(&self) -> Option<Cow<'_, str>> {
        let label = self.label()?;
        Some(match self {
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
    /// The field has no room for the Review card, so Review does not start.
    NoReviewCard,
    /// Review ended with every Correction skipped.
    ReviewKept {
        skipped: usize,
        partial: bool,
    },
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
    Correction(CorrectionError),
    Rewrite(RewriteError),
    Download(DownloadError),
}

/// The widest a card may be, in logical pixels.
pub const CARD_MAX_WIDTH: f64 = 380.0;
const CARD_ROW_HEIGHT: f64 = 24.0;
const CARD_PADDING: f64 = 8.0;
const CARD_GAP: f64 = 4.0;
/// Review's card: the from → to line, a line of context, the progress dots and the keys.
pub(crate) const REVIEW_CARD_HEIGHT: f64 = 96.0;
const REVIEW_CARD_MIN_WIDTH: f64 = 188.0;

/// Surface bounds in the same logical screen coordinates as the field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfacePlacement {
    pub work_area: ScreenRect,
    /// The pixelated status orb's square, shown while busy or attached to a card or result
    /// capsule. `None` when the field is too narrow to hold one without overlapping its text.
    pub orb: Option<ScreenRect>,
    pub capsule: ScreenRect,
    /// Where a card may open, from the capsule's side of the field.
    pub card_slot: CardSlot,
}

/// Room for a card. The card hangs from the capsule, on the side away from
/// the field, and its right edge lines up with the field's right edge.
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
    pub rect: ScreenRect,
    /// How many changes the card lists, from the first. The rest read "+N more".
    pub rows: usize,
    pub more: usize,
}

impl CardSlot {
    /// Where Review's card goes, or `None` when the field has no room for it.
    pub(crate) fn review_rect(self) -> Option<ScreenRect> {
        let width = CARD_MAX_WIDTH.min(self.right - self.left);
        let room = (self.limit_y - self.from_y).abs() - CARD_GAP;
        if width < REVIEW_CARD_MIN_WIDTH || room < REVIEW_CARD_HEIGHT {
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
        if width < 188.0 || height < crate::rewrite::MIN_CARD_HEIGHT {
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
    pub(crate) fn for_undo_notice(mut self) -> Self {
        let right = self.capsule.right();
        self.capsule.width = 176.0_f64.min(right - self.card_slot.left);
        self.capsule.x = right - self.capsule.width;
        self.orb = None;
        self
    }

    /// Widen the capsule to the left, keeping its right edge, but not past the work area.
    /// The default width fits short labels; longer ones need more room. When the placement
    /// carries an attached orb, keep the orb at the widened capsule's trailing edge.
    pub fn with_capsule_width(mut self, width: f64) -> Self {
        let capsule = &mut self.capsule;
        let width = width.clamp(capsule.width, self.work_area.width.max(capsule.width));
        let right = capsule.right();
        capsule.x = (right - width).max(self.work_area.x);
        // When the left edge hits the work area, keep the full width instead of
        // shrinking the capsule (which would cut a label like the undo cue).
        capsule.width = width.min(self.work_area.right() - capsule.x);
        if let Some(orb) = &mut self.orb {
            orb.x = (capsule.right() - orb.width).max(capsule.x);
            orb.y = capsule.y + (capsule.height - orb.height) / 2.0;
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

    fn beside(target: Target, usable: ScreenRect, work_area: ScreenRect) -> Option<Self> {
        const CAPSULE_INSET: f64 = 12.0;
        /// The orb is a compact square; its side is a multiple of the 4 px pixels it draws.
        const ORB_SIZE: f64 = 20.0;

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
