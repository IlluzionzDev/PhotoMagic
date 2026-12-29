//! Whole exports of made-up photos, from the RAW file to the finished one.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use pm_edit::Settings;
use pm_engine::{Develop, Gpu};
use pm_export::{
    About, Existing, ExportOptions, Exporter, Format, Job, Made, Outcome, Output, Sharpen, Sidecar,
    Size,
};
use pm_profile::ProfileLibrary;
use pm_raw::PhotoFile;
use pm_raw::sample::Sample;

struct Batch {
    folder: PathBuf,
    exporter: Exporter,
    outcomes: Receiver<Outcome>,
}

/// Built once for all tests, as the app does it. `None` on a computer without a GPU.
fn shared() -> Option<&'static (Gpu, Arc<Develop>)> {
    static SHARED: OnceLock<Option<(Gpu, Arc<Develop>)>> = OnceLock::new();
    let build = || {
        let gpu = Gpu::for_tests()?;
        let develop = Arc::new(Develop::new(&gpu, Arc::new(ProfileLibrary::builtin())));
        Some((gpu, develop))
    };
    SHARED.get_or_init(build).as_ref()
}

impl Batch {
    /// `None` on a computer without a GPU.
    fn new(name: &str) -> Option<Self> {
        let (gpu, develop) = shared()?;
        let folder = std::env::temp_dir().join(format!("pm-batch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (send, outcomes) = channel();
        let exporter = Exporter::new(gpu, develop.clone(), move |o| send.send(o).unwrap());
        Some(Self { folder, exporter, outcomes })
    }

    fn sample(&self, name: &str, seed: u32) -> PathBuf {
        let path = self.folder.join(format!("{name}.dng"));
        let sample = Sample { width: 480, height: 320, seed, ..Default::default() };
        std::fs::write(&path, sample.dng()).unwrap();
        path
    }

    fn options(&self) -> ExportOptions {
        ExportOptions { folder: Some(self.folder.join("out")), ..Default::default() }
    }

    fn add(&self, source: &Path, outputs: Vec<Output>) {
        let path = source.to_owned();
        self.exporter.add(Job {
            tag: 0,
            complete: None,
            source: source.to_owned(),
            read: Box::new(move || PhotoFile::open(&path)?.decode()),
            settings: Settings::default(),
            about: About::default(),
            sidecar: Some(Sidecar { text: "<edit/>".into(), name: |p| p.with_extension("xmp") }),
            outputs,
        });
    }

    /// Without a graphics card, building the steps alone can take a minute.
    fn next(&self) -> Outcome {
        self.outcomes.recv_timeout(Duration::from_secs(300)).expect("an export")
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn output(name: &str, options: ExportOptions) -> Output {
    Output { name: name.into(), options: Arc::new(options), check: None }
}

#[test]
fn several_files_from_each_photo_and_failures_do_not_stop_a_batch() {
    let Some(batch) = Batch::new("several") else { return };
    let good = [batch.sample("one", 1), batch.sample("two", 2)];
    let bad = batch.folder.join("bad.dng");
    std::fs::write(&bad, b"not a photo at all").unwrap();
    let web = ExportOptions {
        size: Size::LongEdge(240),
        sharpen: Some(Sharpen::default()),
        subfolder: "web".into(),
        ..batch.options()
    };
    let tiff = ExportOptions { format: Format::Tiff, ..batch.options() };
    let dng = ExportOptions { format: Format::Dng, ..batch.options() };
    let original = ExportOptions { format: Format::Original, ..batch.options() };
    for photo in [&good[0], &bad, &good[1]] {
        let name = photo.file_stem().unwrap().to_string_lossy();
        let outputs = [&web, &tiff, &original].map(|o| output(&name, o.clone()));
        batch.add(photo, outputs.to_vec());
    }
    // Sample files are DNG files already, so this one is copied too.
    batch.add(&good[0], vec![output("other", dng)]);

    let mut failed = Vec::new();
    for _ in 0..10 {
        let outcome = batch.next();
        match outcome.result {
            Ok(made) => assert!(made.path().exists()),
            Err(e) => failed.push((outcome.source, format!("{e:#}"))),
        }
    }
    // Copying does not need to understand the file.
    assert_eq!(failed.len(), 2, "{failed:?}");
    assert!(failed.iter().all(|(source, _)| *source == bad));
    let out = batch.folder.join("out");
    for name in ["one", "two"] {
        let small = image::open(out.join("web").join(format!("{name}.jpg"))).unwrap();
        assert_eq!((small.width(), small.height()), (240, 160));
        let large = image::open(out.join(format!("{name}.tif"))).unwrap();
        assert_eq!((large.width(), large.height()), (480, 320));
        assert_eq!(large.color(), image::ColorType::Rgb16);
        assert!(out.join(format!("{name}.xmp")).exists());
    }
    let same = |a: &Path, b: &Path| std::fs::read(a).unwrap() == std::fs::read(b).unwrap();
    assert!(same(&out.join("one.dng"), &good[0]) && same(&out.join("other.dng"), &good[0]));
    let left = |folder: &Path| {
        let names = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name());
        names.filter(|n| n.to_string_lossy().ends_with(".part")).count()
    };
    assert_eq!(left(&out), 0, "nothing half written is left");
}

#[test]
fn exports_can_wait_and_be_cancelled() {
    let Some(batch) = Batch::new("waiting") else { return };
    let photo = batch.sample("one", 3);
    batch.exporter.pause(true);
    assert!(batch.exporter.is_paused());
    let options = ExportOptions { existing: Existing::Skip, ..batch.options() };
    for name in ["a", "a", "b", "c"] {
        batch.add(&photo, vec![output(name, options.clone())]);
    }
    assert!(batch.outcomes.recv_timeout(Duration::from_millis(400)).is_err(), "it was to wait");
    batch.exporter.pause(false);
    assert!(matches!(batch.next().result.unwrap(), Made::File(_)));
    assert!(matches!(batch.next().result.unwrap(), Made::Skipped(_)));
    // Two are left, of which one may have begun.
    let dropped = batch.exporter.cancel_waiting();
    assert!(dropped <= 2, "{dropped}");
    for _ in dropped..2 {
        batch.next();
    }
    assert!(batch.outcomes.recv_timeout(Duration::from_millis(100)).is_err(), "that was all");
}

#[test]
fn a_photo_that_was_read_ahead_waits_and_can_be_dropped() {
    let Some(batch) = Batch::new("ahead") else { return };
    let photo = batch.sample("one", 4);
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    for name in names {
        batch.add(&photo, vec![output(name, batch.options())]);
    }
    assert!(batch.next().result.is_ok());
    batch.exporter.pause(true);
    // What had begun is finished. The photo after it has been read by then, and
    // has to wait like those that have not.
    let quiet = Duration::from_millis(600);
    let mut begun = 1 + std::iter::from_fn(|| batch.outcomes.recv_timeout(quiet).ok()).count();
    let dropped = batch.exporter.cancel_waiting();
    assert!(dropped > 0, "it was to wait");
    batch.exporter.pause(false);
    // Without a graphics card, what had begun can take longer than that.
    while begun + dropped < names.len() {
        assert!(batch.next().result.is_ok());
        begun += 1;
    }

    // The queue goes on as before, with nothing that was dropped before what comes next.
    batch.add(&photo, vec![output("later", batch.options())]);
    let Made::File(path) = batch.next().result.unwrap() else { panic!("there was no such file") };
    assert_eq!(path.file_stem().unwrap(), "later");
    let made = std::fs::read_dir(batch.folder.join("out")).unwrap().count();
    assert_eq!(made, begun + 1);
    assert_eq!(batch.exporter.cancel_waiting(), 0);
}
