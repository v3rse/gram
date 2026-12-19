//! Checks against the real pinned files. Ignored by default: they need the network or the
//! downloaded model, and the timing check needs a quiet machine.
//!
//! ```sh
//! GRAM_LOCAL_DATA=$(mktemp -d) cargo test --release -p gram --test local_real -- --ignored --nocapture real_download
//! GRAM_LOCAL_DATA=<that dir> cargo test --release -p gram --test local_real -- --ignored --nocapture real_timing
//! ```

use std::{path::PathBuf, time::Instant};

use futures::StreamExt;
use gram::provider::local::LocalAssets;
#[cfg(target_os = "linux")]
use gram::{
    SystemClock,
    provider::local::{DEFAULT_IDLE, LocalProvider},
};
#[cfg(target_os = "linux")]
use gram_core::Tone;

fn data() -> PathBuf {
    std::env::var_os("GRAM_LOCAL_DATA")
        .expect("set GRAM_LOCAL_DATA to a folder (not your real data folder)")
        .into()
}

#[cfg(target_os = "linux")]
const PASSAGES: [&str; 6] = [
    "Hi team, I wanted to give everyone a quick update on where we are with the migration project. We finished moving the billing service last week and it went mostly fine, although there were a couple of hiccups with the invoice exports that we had to patch by hand. The next step is the reporting database, which is honestly the scariest part because so many dashboards depend on it. I think we should plan for a freeze window of about two days, and I would really like everyone to flag any concerns before Friday so that we can adjust the schedule if needed. Thanks again for all the hard work on this.",
    "Our company has been serving customers in the region for over fifteen years, and during that time we have built a reputation for reliability, fair prices, and friendly service. We are now excited to announce that we will be opening a second location downtown, which will allow us to reach even more people who have been asking for us to come closer to them. The new store will carry the same products as the original one, plus a small selection of local goods from neighbouring producers. We hope to see many of you at the grand opening next month, where there will be snacks, music, and a few surprises.",
    "I am writing to follow up on the proposal we sent over in March regarding the redesign of your online store. Since then we have had time to review your analytics, and it looks like most visitors leave the site before they ever reach the checkout page. That tells us the problem is probably not the price or the product range, but the way the pages are organised and how long they take to load. We would like to suggest a short trial where we change only the product page layout and measure the result over four weeks, so that you can see the benefit before committing to anything bigger.",
    "The meeting yesterday went longer than expected because we spent most of the time arguing about the roadmap instead of the actual agenda. Some people wanted to push the mobile release to the autumn, while others felt that any delay would hand an advantage to our competitors, who have already shipped something similar. In the end we agreed to keep the original date but to cut two of the planned features, which I think is a reasonable compromise. Please read the notes I shared and reply with any corrections, and let me know if you disagree with how I summarised the decision.",
    "Thank you for contacting support. We are sorry to hear that your order arrived damaged, and we understand how frustrating that must be, especially since it was meant as a gift. To resolve this as quickly as possible, please send us a photo of the package and the damaged item, together with your order number. Once we receive them, we will arrange a replacement to be shipped to you free of charge, or a full refund if you prefer. Replacements usually take three to five working days, and you will receive a tracking number by email as soon as the parcel has been sent.",
    "Last summer my family and I travelled to the coast for two weeks, and it was easily the best holiday we have had in years. We rented a small cottage a few minutes from the beach, and every morning we woke up to the sound of the waves and the smell of fresh bread from the bakery next door. The kids spent hours building sandcastles and hunting for shells, while my partner and I finally had time to read all the books we had been putting off. If you ever get the chance to visit that part of the country, I would strongly recommend it.",
];

#[tokio::test]
#[ignore = "downloads about 570 MB"]
async fn real_download() {
    let assets = LocalAssets::pinned(&data());
    assert!(assets.offer().is_some(), "use an empty GRAM_LOCAL_DATA");
    let started = Instant::now();
    let mut last = None;
    let mut download = assets.download();
    while let Some(progress) = download.next().await {
        last = Some(progress.expect("download"));
    }
    println!("downloaded {last:?} in {:?}", started.elapsed());
    assert!(assets.installed());
    let hashed = Instant::now();
    assert!(assets.verify_model());
    println!("verify_model took {:?}", hashed.elapsed());
    assert!(
        assets.verify_runtime(),
        "the staged llama-server runtime does not match its install manifest (files, sizes, digests and symlinks)"
    );
}

#[cfg(target_os = "linux")]
fn p95(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * 0.95).round() as usize]
}

/// Warm, 100-150 words: first text within 1.2 s, done within 6 s at p95 (GRAM-39).
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "needs the downloaded model; run on a quiet machine"]
async fn real_timing() {
    let provider = LocalProvider::installed_under(
        data(),
        std::env::var_os("XDG_RUNTIME_DIR").map(Into::into),
        SystemClock,
    );
    let loading = Instant::now();
    provider
        .warm_up(Some(DEFAULT_IDLE))
        .await
        .expect("server starts");
    println!("server up in {:?}", loading.elapsed());
    let (mut first_texts, mut totals) = (Vec::new(), Vec::new());
    for round in 0..5 {
        for passage in PASSAGES {
            let started = Instant::now();
            let mut answer = provider.rewrite(Some(DEFAULT_IDLE), passage.into(), Tone::Concise);
            let mut first = None;
            let mut text = String::new();
            while let Some(chunk) = answer.next().await {
                let chunk = chunk.expect("chunk");
                if first.is_none() && !chunk.is_empty() {
                    first = Some(started.elapsed().as_secs_f64());
                }
                text.push_str(&chunk);
            }
            if round == 0 && passage == PASSAGES[0] {
                println!("sample: {}", &text[..text.len().min(160)]);
            }
            first_texts.push(first.expect("text"));
            totals.push(started.elapsed().as_secs_f64());
        }
    }
    let (first, total) = (p95(first_texts), p95(totals));
    println!("n=30 first text p95 {first:.3} s, done p95 {total:.3} s");
    assert!(first <= 1.2, "first text p95 {first}");
    assert!(total <= 6.0, "total p95 {total}");
}
