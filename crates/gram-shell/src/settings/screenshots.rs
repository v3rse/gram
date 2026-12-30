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
