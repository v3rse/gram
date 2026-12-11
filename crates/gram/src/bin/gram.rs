use std::{env, ffi::OsString, process::ExitCode};

#[cfg(target_os = "linux")]
#[path = "../daemon.rs"]
mod daemon;

/// Check a signature file against the release key compiled into this binary.
fn verify_signature(message: &OsString, signature: &OsString) -> Result<(), String> {
    let read = |path: &OsString| {
        std::fs::read(path)
            .map_err(|error| format!("Could not read {}: {error}", path.to_string_lossy()))
    };
    gram::release_key::check_signature(
        gram::release_key::public_key(),
        &read(message)?,
        &read(signature)?,
    )?;
    println!("The signature matches the release key compiled into gram.");
    Ok(())
}

fn main() -> ExitCode {
    // The pinned runtime reads this before its environment API can disable telemetry.
    // SAFETY: This runs at process entry, before Tokio or ONNX starts any threads.
    unsafe { env::set_var("ORT_DISABLE_TELEMETRY", "1") };
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [command] if command == "licenses" => {
            print!("{}", gram_shell::THIRD_PARTY_LICENSES);
            Ok(())
        }
        [command] if command == "version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        [command] if command == "target" => {
            println!("{}", gram::release_key::BUILD_TARGET);
            Ok(())
        }
        [command, message, signature] if command == "verify-signature" => {
            verify_signature(message, signature)
        }
        #[cfg(target_os = "macos")]
        [command, rest @ ..] if command == "__supervise-llama" => {
            return gram::provider::local::run_llama_supervisor(rest);
        }
        args => run_desktop(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
fn run_desktop(args: &[OsString]) -> Result<(), String> {
    let runtime =
        tokio::runtime::Runtime::new().map_err(|error| format!("Cannot start gram: {error}"))?;
    let result = runtime.block_on(daemon::run(args));
    // A Setup prompt holds a blocking thread for up to five minutes. Quit does not wait for it.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    result
}

#[cfg(target_os = "macos")]
fn run_desktop(_: &[OsString]) -> Result<(), String> {
    gram::host::Platform::connect()
        .map(drop)
        .map_err(|error| format!("gram desktop on macOS: {error}"))
}
