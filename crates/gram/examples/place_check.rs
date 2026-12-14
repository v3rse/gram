//! Live check: where would gram's surfaces land for the focused field?
//!
//! Prints rectangles only, never field text, then shows the busy orb and the
//! capsule, with its change card, at the placement gram computed so a screenshot
//! can confirm them. `cards` holds the card for 1, 2 and 3 changes, the sizes a
//! real Fix on a fixture with a few typos can produce.
//! Run it from a session whose focused window holds the field; see
//! `scripts/check-placement.sh`. Pass `--no-show` to print the rectangles only.
#[cfg(target_os = "linux")]
use std::{env, time::Duration};

#[cfg(target_os = "linux")]
use gram_core::{
    AppliedCorrection, PlatformAdapter, SurfacePlacement, SurfaceState,
    platform::{FieldGeometry, LocateTarget, ScreenRect},
};
#[cfg(target_os = "linux")]
use gram_linux::LinuxPlatform;
#[cfg(target_os = "linux")]
use zbus::connection::Builder;

#[cfg(target_os = "linux")]
fn json(rect: Option<ScreenRect>) -> String {
    rect.map_or("null".into(), |r| {
        format!("[{},{},{},{}]", r.x, r.y, r.width, r.height)
    })
}

#[cfg(target_os = "linux")]
async fn locate() -> Result<FieldGeometry, String> {
    let session = Builder::session()
        .map_err(|e| e.to_string())?
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let platform = LinuxPlatform::connect(&session)
        .await
        .map_err(|e| e.to_string())?;
    let field = platform
        .focus()
        .await
        .map_err(|e| e.to_string())?
        .and_then(|focus| focus.field)
        .ok_or("no focused field")?;
    platform
        .locate(&field.id, LocateTarget::Field)
        .await
        .map_err(|e| e.to_string())
}

/// The state a real one-change Fix shows, card included.
#[cfg(target_os = "linux")]
fn applied(placement: SurfacePlacement) -> SurfaceState {
    SurfaceState::Applied {
        changes: vec![AppliedCorrection {
            before: String::new(),
            after: String::new(),
        }],
        skipped: 0,
        shown_at: std::time::Instant::now(),
        placement: Some(placement),
        card: placement.applied_card(1),
        partial: false,
        interrupted: false,
        undo_key: Some("Ctrl+Z".into()),
    }
}

#[cfg(target_os = "linux")]
fn orb_halo(placement: &SurfacePlacement) -> Option<gram_core::platform::ScreenRect> {
    let orb = placement.orb?;
    let work = placement.work_area;
    let x = (orb.x - gram_core::ORB_HALO).max(work.x);
    let y = (orb.y - gram_core::ORB_HALO).max(work.y);
    let right = (orb.right() + gram_core::ORB_HALO).min(work.right());
    let bottom = (orb.bottom() + gram_core::ORB_HALO).min(work.bottom());
    Some(gram_core::platform::ScreenRect {
        x,
        y,
        width: (right - x).max(0.0),
        height: (bottom - y).max(0.0),
    })
}

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() -> Result<(), String> {
    let show = env::args().all(|arg| arg != "--no-show");
    let geometry = locate().await?;
    let placement = SurfacePlacement::for_field(geometry);
    let applied_placed = placement.and_then(|p| gram_shell::outcome_placement(&applied(p)));
    println!(
        "{{\"bounds\":{},\"visible\":{},\"caret\":{},\"window\":{},\"work_area\":{},\
         \"capsule\":{},\"apply\":{},\"orb\":{},\"apply_orb_halo\":{},\"cards\":[{}],\
         \"shadow_margin\":{{\"side\":{},\"away\":{},\"above\":{}}}}}",
        json(geometry.bounds),
        json(geometry.visible_bounds),
        json(geometry.caret),
        json(Some(geometry.window)),
        json(Some(geometry.work_area)),
        json(placement.map(|p| p.capsule)),
        // The Apply capsule widens, shifts left, and spaces vertically so the half-outside
        // orb and its soft halo stay within placement limits and clear of the field.
        json(applied_placed.map(|p| p.capsule)),
        json(placement.and_then(|p| p.orb)),
        json(applied_placed.as_ref().and_then(orb_halo)),
        (1..=3)
            .map(|changes| {
                json(
                    applied_placed
                        .and_then(|p| p.card_slot.card_for(changes))
                        .map(|card| card.rect),
                )
            })
            .collect::<Vec<_>>()
            .join(","),
        gram_shell::SHADOW_MARGIN_SIDE,
        gram_shell::SHADOW_MARGIN_AWAY,
        applied_placed.is_some_and(|p| p.card_slot.above),
    );
    let Some(placement) = placement.filter(|_| show) else {
        return Ok(());
    };
    gram_shell::run(move |shell| {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            shell.present(&SurfaceState::Busy {
                placement: Some(placement),
            });
            tokio::time::sleep(Duration::from_secs(3)).await;
            // The orb is drawn; swap to the capsule and hold it for the screenshot.
            shell.present(&applied(placement));
            tokio::time::sleep(Duration::from_secs(6)).await;
            shell.quit();
        });
    });
    Ok(())
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), &'static str> {
    Err("This example uses the Linux host.")
}
