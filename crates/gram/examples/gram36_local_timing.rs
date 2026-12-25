#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use std::time::{Duration, Instant};

#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use futures::StreamExt;
#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use gram::provider::OpenAiCompatible;
#[cfg(all(target_os = "linux", not(feature = "local-only")))]
use gram_core::{Rewriter, Tone};

#[cfg(all(target_os = "linux", not(feature = "local-only")))]
#[tokio::main]
async fn main() {
    let endpoint = std::env::args().nth(1).unwrap();
    let provider =
        OpenAiCompatible::new(&endpoint, "qwen08", None, Duration::from_secs(30)).unwrap();
    let passages = [
        "I wanted to send a quick update about the library opening because a few people asked whether the study rooms would be ready on Monday morning. We finished moving the desks this afternoon, and the room bookings are now available online. The old booking link still works and goes to the same calendar. If you have an appointment with one of the librarians, please use the side entrance until the front steps are repaired. We will put up a sign on Friday so visitors can find the door easily. Volunteers who offered to help put books back on the shelves can come any time after lunch. Please let me know if you want a lift or have a question about the schedule.",
        "The community garden will open earlier on Saturday so the volunteers can plant before the warmest part of the day. The gate beside the bus stop will be unlocked at eight, and someone from the committee will be there to hand out gloves and tools. You can bring your own tools if you prefer, though we have enough spades and watering cans for everyone. The first job is to clear the path near the water tank so people can take supplies to the new beds. After that, we will split into small groups and move the seedlings from the greenhouse. We will leave around noon if everything goes to plan. Please bring a bottle of water and dress for wet ground.",
        "Our team finished the first round of testing on the booking system yesterday afternoon. Most of the people who tried it were able to reserve a room without asking for help. Two people had trouble finding the option to change the date after they had picked a room. We are going to move that option to the top of the form and make the words on the button clearer. Once the change is ready, we will ask the same group to repeat the test and tell us whether it helps. Thank you to everyone who took time to try the new form this week. Your feedback is helping us fix problems before we send the link to the wider group.",
        "The station will close the east entrance next week while workers replace the lift. The west entrance will stay open throughout the work, and the usual trains will run from the same platforms. People coming from the bus stop will need to follow the signs around the front of the building. A member of staff will be at the crossing during the morning rush to help anyone who needs directions. The lift near platform two will still be in service. If you have a ticket for an early train, allow another five minutes to reach the platform. The station expects to reopen the east entrance the following Friday, but the date may change if the workers need more time.",
        "We are collecting warm coats for the school swap on Thursday afternoon. Please bring anything you want to donate to the office by Wednesday so we have time to sort it by size. The items should be clean and in good shape. There is no need to bring something in order to take something, and families can take as many items as they need. The swap will start when the last classes finish and will run in the hall until six. Anything left over will go to the community centre the next morning. A few people have asked whether we need help setting up tables. We could use two more volunteers at half past two if anyone is free.",
        "On Friday, we will move the files for the training course into a new shared folder. The links in the course schedule will change at the same time. Please finish any edits in the old folder by Thursday evening so all of your work makes it into the new one. The old files will stay open for viewing for another week in case anyone needs to check what changed. If you cannot find a file you were working on, send us the old link and the name of the document. We will post a short update in the course chat once the new folder is ready. Everyone will keep the same access they have today.",
    ];
    let mut measurements = Vec::new();
    for (sample, (passage, tone)) in passages
        .into_iter()
        .zip(Tone::ALL.into_iter().cycle())
        .enumerate()
    {
        let words = passage.split_whitespace().count();
        assert!((100..=150).contains(&words));
        let started = Instant::now();
        let mut output = provider.rewrite(passage.into(), tone);
        let mut first = None;
        while let Some(chunk) = output.next().await {
            if !chunk.unwrap().trim().is_empty() {
                first.get_or_insert_with(|| started.elapsed().as_secs_f64());
            }
        }
        let first = first.unwrap();
        let total = started.elapsed().as_secs_f64();
        println!(
            "sample={} words={words} tone={} first={first:.3}s complete={total:.3}s",
            sample + 1,
            tone.label()
        );
        measurements.push((first, total));
    }
    let warm = &measurements[1..];
    let first = warm.iter().map(|sample| sample.0).fold(0.0, f64::max);
    let total = warm.iter().map(|sample| sample.1).fold(0.0, f64::max);
    println!(
        "warm samples={} measured p95 first={first:.3}s complete={total:.3}s",
        warm.len()
    );
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), &'static str> {
    Err("This example uses the Linux host.")
}

#[cfg(all(target_os = "linux", feature = "local-only"))]
fn main() -> Result<(), &'static str> {
    Err("This development example needs --no-default-features.")
}
