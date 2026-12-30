//! Render synthetic Settings, Welcome and feedback windows without opening a desktop connection.
use super::{Page, Palette, SIZE, tests::model, view};
use gram_core::{OnboardingFlow, SurfaceTheme};
use rune::{
    Env, Runtime,
    render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer, write_png},
};

#[test]
#[ignore = "requires a headless GPU adapter"]
fn theme_screenshots() {
    let dir = std::env::var_os("GRAM_CHECK_SHOTS").map(std::path::PathBuf::from);
    let gpu = Gpu::headless();
    let (w, h) = (SIZE.0 as u32, SIZE.1 as u32);
    let format = OFFSCREEN_FORMAT.remove_srgb_suffix();
    let target = Offscreen::with_format(&gpu.device, w, h, format);
    for (mode, dark, high) in [
        ("light", false, false),
        ("dark", true, false),
        ("light-high", false, true),
        ("dark-high", true, true),
    ] {
        for (page, name, orb) in [
            (Page::General, "general", "sidebar-orb"),
            (Page::Theme, "settings", "sidebar-orb"),
            (Page::Help, "welcome", "welcome-orb"),
            (Page::Help, "feedback", "feedback-orb"),
        ] {
            let mut centers = Vec::new();
            for theme in SurfaceTheme::ALL {
                let mut state = model(None);
                state.page = page;
                state.info.config.theme = theme;
                state.reduced_motion = true;
                state.onboarding = OnboardingFlow::new(name == "welcome", false);
                if name == "feedback" {
                    state.feedback = super::feedback::tests::sample();
                }
                let mut rt = Runtime::new(state, view, SIZE, Env::new(dark, 1.0));
                rt.set_system_increased_contrast(high);
                rt.set_srgb_blend(true);
                rt.frame(0.0);
                let mut renderer = Renderer::new(&gpu.device, format);
                renderer.set_srgb_blend(true);
                renderer.prepare(
                    &gpu.device,
                    &gpu.queue,
                    &mut rt.text.atlas,
                    &rt.instances,
                    (w, h),
                );
                renderer.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                renderer.draw(&mut encoder, &target.view, [0.0; 4]);
                target.copy(&mut encoder);
                gpu.queue.submit([encoder.finish()]);
                let pixels = target.read(&gpu.device);
                let file = format!("{name}-{}-{mode}.png", theme.id());
                if let Some(dir) = &dir {
                    write_png(&dir.join(&file), w, h, &pixels).unwrap();
                }
                let pixel = |x: u32, y: u32| {
                    let i = ((y * w + x) * 4) as usize;
                    &pixels[i..i + 3]
                };
                let p = Palette::new(theme, dark, high);
                let expected = if page == Page::Help {
                    p.panel
                } else {
                    p.sidebar
                };
                let [r, g, b] = pixel(8, h - 8) else {
                    unreachable!()
                };
                assert_eq!(
                    format!("#{r:02x}{g:02x}{b:02x}ff"),
                    expected.hex(),
                    "{file}"
                );
                // Sample inside the lens, away from antialiasing and the changing background.
                let (x, y) = rt.find(orb).unwrap();
                let lens: Vec<_> = (0..5)
                    .flat_map(|i| pixel(x as u32 + i - 2, y as u32))
                    .copied()
                    .collect();
                assert!(!centers.contains(&lens), "repeated orb in {file}");
                centers.push(lens);
            }
        }
    }
}

#[test]
#[ignore = "requires a headless GPU adapter"]
fn orb_motion_pixels() {
    use crate::{Finish, OrbKind};
    use gram_core::platform::ScreenRect;
    use rune::el;

    // Each row is one finish and state. Compare actual pixels, including at the
    // smaller pop-up size, so different palettes alone cannot pass this test.
    const TIMES: [f32; 5] = [0.0, 0.35, 0.7, 1.05, 1.4];
    const SIDE: u32 = 64;
    let gpu = Gpu::headless();
    let format = OFFSCREEN_FORMAT.remove_srgb_suffix();
    const HEIGHT: u32 = SIDE * 9;
    let target = Offscreen::with_format(&gpu.device, SIDE, HEIGHT, format);
    let mut renderer = Renderer::new(&gpu.device, format);
    renderer.set_srgb_blend(true);
    for size in [20, 36] {
        for reduced in [false, true] {
            // Use identical pixel coordinates for every timestamp. Otherwise
            // subpixel rounding can look like motion in a still frame.
            let frames = TIMES.map(|elapsed| {
                let mut rt = Runtime::new(
                    (size, reduced, elapsed),
                    |&(size, reduced, elapsed), _| {
                        let mut column = el()
                            .size(SIDE as f32, HEIGHT as f32)
                            .fill(crate::rgb(23, 28, 37, 1.0));
                        let inset = f64::from(SIDE - size) / 2.0;
                        let mut rect = ScreenRect {
                            x: inset,
                            y: inset,
                            width: size.into(),
                            height: size.into(),
                        };
                        for theme in SurfaceTheme::ALL {
                            let finish = Finish {
                                theme,
                                high_contrast: false,
                            };
                            for kind in [OrbKind::Steady, OrbKind::Busy, OrbKind::Streaming] {
                                column = column.child(finish.orb(rect, kind, elapsed, reduced));
                                rect.y += f64::from(SIDE);
                            }
                        }
                        column
                    },
                    (SIDE as f32, HEIGHT as f32),
                    Env::new(true, 1.0),
                );
                rt.set_srgb_blend(true);
                rt.frame(0.0);
                renderer.prepare(
                    &gpu.device,
                    &gpu.queue,
                    &mut rt.text.atlas,
                    &rt.instances,
                    (SIDE, HEIGHT),
                );
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                renderer.draw(&mut encoder, &target.view, [0.0; 4]);
                target.copy(&mut encoder);
                gpu.queue.submit([encoder.finish()]);
                target.read(&gpu.device)
            });
            if let Some(dir) = std::env::var_os("GRAM_CHECK_SHOTS") {
                let mut pixels = Vec::new();
                for y in 0..HEIGHT as usize {
                    let stride = SIDE as usize * 4;
                    for frame in &frames {
                        pixels.extend_from_slice(&frame[y * stride..(y + 1) * stride]);
                    }
                }
                let name = format!("orbs-{size}-reduced-{reduced}.png");
                let path = std::path::PathBuf::from(dir).join(name);
                write_png(&path, SIDE * TIMES.len() as u32, HEIGHT, &pixels).unwrap();
            }
            if reduced {
                assert!(
                    frames.iter().all(|frame| *frame == frames[0]),
                    "size {size}"
                );
                continue;
            }
            let mut profiles = Vec::new();
            for row in 0..9 {
                let bytes = (SIDE * SIDE * 4) as usize;
                let range = row * bytes..(row + 1) * bytes;
                let base = &frames[0][range.clone()];
                let mut profile = Vec::new();
                for frame in &frames[1..] {
                    profile.extend(
                        frame[range.clone()]
                            .iter()
                            .zip(base)
                            .map(|(&a, &b)| a.abs_diff(b)),
                    );
                }
                assert!(
                    profile.iter().any(|&delta| delta >= 4),
                    "row {row}, size {size}"
                );
                assert!(!profiles.contains(&profile), "repeated motion in row {row}");
                profiles.push(profile);
            }
        }
    }
}
