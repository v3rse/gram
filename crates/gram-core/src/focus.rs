use crate::{
    Config, SurfaceError,
    platform::{FieldId, PlatformAdapter},
};

/// What the focused field's metadata allows. No text is read to decide this.
pub(crate) enum Focused {
    Field(FieldId),
    /// The focused app is on the Blocklist. Holds its name.
    Blocked(String),
    Password,
    NoField,
}

/// The Blocklist and password rules for every flow that reads text.
pub(crate) async fn focused_field(
    platform: &impl PlatformAdapter,
    config: &Config,
) -> Result<Focused, SurfaceError> {
    lookup_field(platform, config, None).await
}

pub(crate) async fn lookup_field(
    platform: &impl PlatformAdapter,
    config: &Config,
    previous_fix: Option<&FieldId>,
) -> Result<Focused, SurfaceError> {
    let Some(app) = platform
        .focused_app()
        .await
        .map_err(SurfaceError::Platform)?
    else {
        return Ok(Focused::NoField);
    };
    if config.blocks(&app.id) {
        return Ok(Focused::Blocked(app.name));
    }

    let focus = match previous_fix {
        Some(previous) => platform.focus_for_repeat(&app, previous).await,
        None => platform.focus_for_app(&app).await,
    };
    let Some(focus) = focus.map_err(SurfaceError::Platform)? else {
        return Ok(Focused::NoField);
    };
    // Focus may have changed since we looked up the app.
    if config.blocks(&focus.app.id) {
        return Ok(Focused::Blocked(focus.app.name));
    }
    let Some(field) = focus.field else {
        return Ok(Focused::NoField);
    };
    if field.is_password {
        return Ok(Focused::Password);
    }
    Ok(Focused::Field(field.id))
}
