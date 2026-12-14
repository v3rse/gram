use gram_core::{CardKind, RewriteCard, Tone, platform::ScreenRect};
use rune::{El, TextStyle, row, text};

use super::{GlassSpec, blue, glass_surface, muted_ink, primary_ink, rgb};

const INSET: f32 = 12.0;
const ROW_HEIGHT: f32 = 18.0;

pub(super) fn view(
    rect: ScreenRect,
    card: &RewriteCard,
    streaming: bool,
    above: bool,
    has_orb: bool,
    high_contrast: bool,
) -> El {
    let (width, height) = (rect.width as f32, rect.height as f32);
    let content_width = width - 2.0 * INSET;
    if card.kind != CardKind::Preview {
        return consent_view(rect, card, above, has_orb, high_contrast);
    }
    let chip_width = (content_width - 8.0) / 3.0;
    let light = primary_ink(high_contrast);
    let muted = muted_ink(high_contrast);

    let tones = row()
        .absolute(INSET, 8.0)
        .gap(4.0)
        .children(Tone::ALL.map(|tone| {
            let selected = card.tone == tone;
            let chip = row()
                .size(chip_width, 22.0)
                .radius(11.0)
                .items_center()
                .justify_center();
            let chip = match (selected, high_contrast) {
                (true, true) => chip
                    .fill(rgb(219, 236, 255, 1.0))
                    .border(1.0, rgb(255, 255, 255, 1.0)),
                (true, false) => chip.fill(blue()),
                (false, true) => chip
                    .fill(rgb(25, 31, 43, 1.0))
                    .border(1.5, rgb(255, 255, 255, 0.90)),
                (false, false) => chip
                    .fill(rgb(255, 255, 255, 0.08))
                    .border(1.0, rgb(255, 255, 255, 0.14)),
            };
            chip.child(
                text(tone.label())
                    .font(TextStyle::new(11.0, if selected { 650.0 } else { 500.0 }))
                    .color(if selected {
                        rgb(17, 21, 29, 1.0)
                    } else {
                        light
                    }),
            )
        }));

    let hint = if !card.catches_keys {
        "Keys unavailable in this field".into()
    } else if card.page < card.pages {
        crate::platform::rewrite_next_hint(card.page, card.pages)
    } else if streaming {
        crate::platform::REWRITE_STREAMING_HINT.into()
    } else {
        crate::platform::REWRITE_READY_HINT.into()
    };
    let label = |value: &str, y: f32| {
        text(value)
            .absolute(INSET, y)
            .max_w(content_width)
            .font(TextStyle::new(10.0, 500.0))
            .color(muted)
    };
    glass_surface(
        rect,
        10.0,
        GlassSpec {
            above,
            cast_shadow: true,
            orb_glow: has_orb,
            high_contrast,
        },
    )
    .child(tones)
    .children(card.text.split('\n').enumerate().map(|(index, line)| {
        let line = if index == 0 && line.is_empty() && streaming {
            "Rewriting…"
        } else {
            line
        };
        text(line)
            .absolute(INSET, 38.0 + index as f32 * ROW_HEIGHT)
            .font(TextStyle::new(12.0, 400.0).mono().lh(ROW_HEIGHT))
            .color(light)
    }))
    .children(
        card.capped
            .then(|| label("Read limit reached", height - 33.0)),
    )
    .child(label(&hint, height - 18.0))
}

/// The card that asks before a download, then shows how far it has got.
fn consent_view(
    rect: ScreenRect,
    card: &RewriteCard,
    above: bool,
    has_orb: bool,
    high_contrast: bool,
) -> El {
    let (width, height) = (rect.width as f32, rect.height as f32);
    let content_width = width - 2.0 * INSET;
    let light = primary_ink(high_contrast);
    let muted = muted_ink(high_contrast);
    let hint = match (&card.kind, card.catches_keys) {
        (_, false) => "Keys unavailable in this field",
        (CardKind::Downloading(_), true) => "Esc cancel",
        _ => crate::platform::CONSENT_DOWNLOAD_HINT,
    };
    let progress = match &card.kind {
        CardKind::Downloading(progress) => {
            Some(progress.done as f32 / progress.total.max(1) as f32)
        }
        _ => None,
    };
    glass_surface(
        rect,
        10.0,
        GlassSpec {
            above,
            cast_shadow: true,
            orb_glow: has_orb,
            high_contrast,
        },
    )
    .children(card.text.split('\n').enumerate().map(|(index, line)| {
        text(line)
            .absolute(INSET, 12.0 + index as f32 * ROW_HEIGHT)
            .font(TextStyle::new(12.0, 400.0).mono().lh(ROW_HEIGHT))
            .color(light)
    }))
    .children(progress.map(|fraction| {
        let track = rune::el()
            .absolute(INSET, height - 26.0)
            .size(content_width, 3.0)
            .radius(1.5)
            .fill(rgb(255, 255, 255, if high_contrast { 0.35 } else { 0.14 }));
        track.child(
            rune::el()
                .size(content_width * fraction.clamp(0.0, 1.0), 3.0)
                .radius(1.5)
                .fill(blue()),
        )
    }))
    .child(
        text(hint)
            .absolute(INSET, height - 18.0)
            .max_w(content_width)
            .font(TextStyle::new(10.0, 500.0))
            .color(muted),
    )
}
