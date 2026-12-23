//! `pm render <raw> <out.png>` renders a photo without opening a window.
//! `pm bench <raw>...` measures the performance targets in docs/PLAN.md.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use half::f16;
use pm_engine::{
    Develop, DisplaySpace, Gpu, GridLayout, HistogramReader, Settings, ThumbnailGrid, View,
};
use pm_raw::RawFile;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["render", input, output] => render(Path::new(input), Path::new(output)),
        ["bench", ..] if args.len() > 1 => {
            bench(&args[1..].iter().map(PathBuf::from).collect::<Vec<_>>())
        }
        _ => bail!("usage: pm render <raw> <out.png> | pm bench <raw>..."),
    }
}

/// Renders at up to 1600 pixels, next to the camera's own preview.
fn render(input: &Path, output: &Path) -> Result<()> {
    let gpu = Gpu::headless()?;
    let develop = Develop::new(&gpu, DisplaySpace::Srgb);
    let file = RawFile::open(input)?;
    let raw = file.decode()?;
    println!(
        "{:?}\n{}x{} cfa {:?} black {:?} white {:?} wb {:?} turns {}",
        raw.info, raw.width, raw.height, raw.cfa, raw.black, raw.white, raw.wb, raw.quarter_turns
    );
    let photo = develop.load(&raw);
    let (w, h) = photo.size();
    let scale = 1600.0 / w.max(h) as f32;
    let size = ((w as f32 * scale) as u32, (h as f32 * scale) as u32);
    let target = gpu.photo_target(size);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    develop.render(
        &mut encoder,
        &photo,
        &Settings::default(),
        &View::default(),
        &target.create_view(&Default::default()),
        size,
    );
    gpu.queue.submit([encoder.finish()]);
    let pixels: Vec<u8> = gpu
        .read_texture(&target)?
        .chunks_exact(8)
        .flat_map(|p| {
            [0, 2, 4].map(|i| {
                let v = f16::from_le_bytes([p[i], p[i + 1]]).to_f32();
                (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
            })
        })
        .collect();
    let ours = image::RgbImage::from_raw(size.0, size.1, pixels).context("size mismatch")?;
    ours.save(output)?;
    println!("ours   mean {:?}", mean(&ours));
    if let Some(p) = file.preview()? {
        let camera = image::RgbaImage::from_raw(p.width, p.height, p.rgba).context("size")?;
        let camera = image::DynamicImage::from(camera).into_rgb8();
        println!("camera mean {:?}  ({}x{})", mean(&camera), p.width, p.height);
        camera.save(output.with_extension("camera.png"))?;
    }
    Ok(())
}

fn mean(image: &image::RgbImage) -> [f32; 3] {
    let mut sum = [0u64; 3];
    for p in image.pixels() {
        for i in 0..3 {
            sum[i] += u64::from(p.0[i]);
        }
    }
    sum.map(|s| s as f32 / (image.width() * image.height()) as f32)
}

struct Timings(Vec<f64>);

impl Timings {
    fn collect(count: usize, mut f: impl FnMut(usize)) -> Self {
        let mut samples: Vec<f64> = (0..count)
            .map(|i| {
                let start = Instant::now();
                f(i);
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        samples.sort_by(f64::total_cmp);
        Self(samples)
    }

    fn at(&self, fraction: f64) -> f64 {
        self.0[((self.0.len() - 1) as f64 * fraction).round() as usize]
    }

    fn report(&self, name: &str, target: f64) {
        let p95 = self.at(0.95);
        println!(
            "{} {name:<44} median {:>7.2} ms   p95 {p95:>7.2} ms   target {target:>5.0} ms",
            if p95 <= target { "ok  " } else { "MISS" },
            self.at(0.5),
        );
    }
}

fn bench(files: &[PathBuf]) -> Result<()> {
    let gpu = Gpu::headless()?;
    let info = gpu.adapter.get_info();
    println!("{} ({:?})", info.name, info.backend);
    let start = Instant::now();
    let develop = Develop::new(&gpu, DisplaySpace::DisplayP3);
    println!("     engine start-up {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);

    // Opening. Files are visited in turn so that no run repeats the last one.
    let rounds = files.len().max(12);
    let mut failure = None;
    let mut attempt = |r: Result<()>| {
        if let Err(e) = r {
            failure = Some(e);
        }
    };
    Timings::collect(rounds, |i| {
        attempt(RawFile::open(&files[i % files.len()]).and_then(|f| f.preview()).map(drop))
    })
    .report("open: embedded preview", 50.0);
    Timings::collect(rounds, |i| {
        attempt(RawFile::open(&files[i % files.len()]).and_then(|f| f.decode()).map(drop))
    })
    .report("open: decode RAW (CPU)", 400.0);

    let raw = RawFile::open(&files[0])?.decode()?;
    Timings::collect(12, |_| {
        develop.load(&raw);
        gpu.wait();
    })
    .report("open: upload, demosaic, analyse (GPU)", 400.0);
    Timings::collect(rounds, |i| {
        attempt(RawFile::open(&files[i % files.len()]).and_then(|f| f.decode()).map(|raw| {
            develop.load(&raw);
            gpu.wait();
        }))
    })
    .report("open: full RAW ready, end to end", 400.0);
    if let Some(e) = failure {
        return Err(e);
    }

    // Sliders. Every frame changes settings and waits for the GPU to finish.
    let photo = develop.load(&raw);
    gpu.wait();
    let screen = (2560, 1600);
    let target = gpu.photo_target(screen);
    let target_view = target.create_view(&Default::default());
    let histogram = HistogramReader::new(&gpu);
    let draw = |i: usize, view: View| {
        let t = (i as f32 * 0.05).sin();
        let settings = Settings {
            exposure: t,
            temperature: t * 0.5,
            contrast: 0.3,
            highlights: -t,
            shadows: t,
            clarity: 0.5,
            vibrance: 0.3,
            ..Default::default()
        };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        develop.render(&mut encoder, &photo, &settings, &view, &target_view, screen);
        histogram.record(&mut encoder, &target_view, screen);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait();
    };
    Timings::collect(400, |i| draw(i, View::default()))
        .report("slider: fit view, 2560x1600 + histogram", 16.0);
    let zoomed = View { zoom: Some(1.0), centre: [0.5, 0.5] };
    Timings::collect(400, |i| draw(i, zoomed))
        .report("slider: 100% view, 2560x1600 + histogram", 16.0);

    bench_grid(&gpu, &target_view, screen);
    println!("     peak memory {} MB", peak_memory_mb());
    Ok(())
}

/// Scrolls 50,000 cells quickly, loading thumbnails as they appear.
fn bench_grid(gpu: &Gpu, target: &wgpu::TextureView, size: (u32, u32)) {
    const COUNT: usize = 50_000;
    let mut grid = ThumbnailGrid::new(gpu, 512);
    let layout = GridLayout::new(size.0 as f32, 260.0, 12.0);
    let end = layout.content_height(COUNT) - size.1 as f32;
    let thumbs: Vec<Vec<u8>> = (0..16u8).map(|i| vec![i * 15; 256 * 256 * 4]).collect();
    // Four rows a frame is 240 rows a second, far faster than anyone can look.
    let step = (layout.cell.1 + layout.gap) * 4.0;
    let mut blank = 0;
    let timings = Timings::collect(600, |i| {
        let scroll = (i as f32 * step) % end;
        for index in layout.visible(COUNT, scroll, size.1 as f32) {
            grid.insert(index, &thumbs[index % thumbs.len()]);
        }
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        blank += grid.render(&mut encoder, &layout, COUNT, Some(3), scroll, target, size);
        gpu.queue.submit([encoder.finish()]);
        gpu.wait();
    });
    let shown = layout.visible(COUNT, 0.0, size.1 as f32).len();
    timings.report(&format!("grid: 50,000 cells, {shown} visible"), 16.0);
    println!("     blank cells {blank}");
}

fn peak_memory_mb() -> u64 {
    // SAFETY: getrusage only writes to the struct it is given.
    #[cfg(unix)]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        let unit = if cfg!(target_os = "macos") { 1024 * 1024 } else { 1024 };
        return usage.ru_maxrss as u64 / unit;
    }
    #[cfg(not(unix))]
    0
}
