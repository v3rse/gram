const PERMISSION_STEPS: &str = "\
Open System Settings → Privacy & Security.\n\
On macOS 14–26, turn on gram in Accessibility. If gram is missing, add gram.app with +.\n\
On macOS 27+, open System & App Protection Override. If prompted, click Choose Apps. Set each selected app to Always. \
Override System Protections gives gram control of all apps.";

pub(crate) fn access_off() -> String {
    format!(
        "gram needs permission to read and fix text in other apps.\n{PERMISSION_STEPS}\n\
         Return to gram. If access stays off, quit and reopen gram."
    )
}

pub(crate) fn open_failed() -> String {
    format!("Could not open settings. Try again or follow these steps.\n{PERMISSION_STEPS}")
}
