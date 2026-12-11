#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
mod audio;
mod bake;
mod capcut;
mod captions;
mod export;
mod ffmpeg;
mod icons;
mod inspector;
mod library;
mod lut;
mod model;
mod presets;
mod render;
#[cfg(debug_assertions)]
mod robot;
mod sounds;
mod text;
mod timeline;
mod track;
mod transcribe;

use eframe::egui;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [cmd, project, out] = &args[..]
        && cmd == "--render"
    {
        let done = render(project, out);
        ffmpeg::wait_for_decoders();
        if let Err(e) = done {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let viewport = egui::ViewportBuilder::default().with_title("Offcut").with_inner_size([1360.0, 820.0]).with_min_inner_size([800.0, 500.0]);
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends = render::BACKENDS;
    }
    let done = eframe::run_native("Offcut", options, Box::new(|cc| Ok(Box::new(app::App::new(cc, args.first().map(Into::into))))));
    ffmpeg::wait_for_decoders();
    done
}

/// `offcut --render project.offcut out.mp4`
fn render(project: &str, out: &str) -> Result<(), String> {
    let p = model::Project::load(project.as_ref())?;
    let s = export::Settings { path: out.into(), width: p.width, height: p.height, encoder: "libx264".into(), quality: 18 };
    export::run(&p, &s, &mut render::Compositor::headless()?, &Default::default())
}
