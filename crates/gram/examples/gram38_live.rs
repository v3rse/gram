//! One real Rewrite through the Anthropic or OpenCode Provider.
//!
//! `gram38_live opencode [provider/model]` uses the running OpenCode.
//! `gram38_live anthropic <model>` reads `GRAM_ANTHROPIC_API_KEY`.
//! The passage is a fixed sentence; nothing the user typed is sent.

#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use std::time::{Duration, Instant};

#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use futures::StreamExt;
#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use gram::provider::{Anthropic, OpenCode};
#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use gram_core::{RewriteStream, Rewriter, Tone};

#[cfg(all(target_os = "linux", not(feature = "local-only")))]
const PASSAGE: &str = "We was hoping to meet on tuesday, but the room are booked so can \
    we maybe do it another day if thats ok with everyone";

#[cfg(all(target_os = "linux", not(feature = "local-only")))]
#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let kind = args.next().unwrap_or_default();
    let model = args.next().unwrap_or_default();
    let deadline = Duration::from_secs(30);
    let provider: Box<dyn Rewriter> = match kind.as_str() {
        "opencode" => {
            let service = OpenCode::default_service_path().expect("no home directory");
            Box::new(OpenCode::new(&service, &model, deadline).expect("OpenCode is not running"))
        }
        "anthropic" => {
            let key = std::env::var("GRAM_ANTHROPIC_API_KEY").expect("GRAM_ANTHROPIC_API_KEY");
            Box::new(
                Anthropic::new("https://api.anthropic.com/v1", &model, &key, deadline).unwrap(),
            )
        }
        _ => panic!("usage: gram38_live <opencode|anthropic> [model]"),
    };
    let started = Instant::now();
    let mut output: RewriteStream<'_> = provider.rewrite(PASSAGE.into(), Tone::Formal);
    let (mut first, mut chunks, mut text) = (None, 0, String::new());
    while let Some(chunk) = output.next().await {
        match chunk {
            Ok(chunk) => {
                first.get_or_insert_with(|| started.elapsed());
                chunks += 1;
                text.push_str(&chunk);
            }
            Err(error) => {
                println!(
                    "error: {error:?} after {:.2}s",
                    started.elapsed().as_secs_f64()
                );
                return;
            }
        }
    }
    println!(
        "chunks={chunks} first={:.2}s total={:.2}s",
        first.unwrap_or_default().as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
    println!("{text}");
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), &'static str> {
    Err("This example uses the Linux host.")
}

#[cfg(all(target_os = "linux", feature = "local-only"))]
fn main() -> Result<(), &'static str> {
    Err("This development example needs --no-default-features.")
}
