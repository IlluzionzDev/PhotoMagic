use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use pm_edit::HistoryRecord;

use crate::{Edit, EditStore, PhotoId};

#[derive(Clone, Debug, PartialEq)]
pub struct SaveRequest {
    pub id: PhotoId,
    pub photo: PathBuf,
    pub edit: Edit,
    pub history: HistoryRecord,
}

/// Saves edits on its own thread, so a slow disk never holds up the interface.
/// Dropping it waits until everything has been written.
pub struct Saver {
    requests: Option<Sender<SaveRequest>>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    /// `failed` is called with a message if something could not be saved.
    pub fn new(store: EditStore, failed: impl Fn(String) + Send + 'static) -> Self {
        let (requests, incoming) = channel();
        let thread = std::thread::spawn(move || run(&store, &incoming, &failed));
        Self { requests: Some(requests), thread: Some(thread) }
    }

    pub fn save(&self, request: SaveRequest) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(store: &EditStore, incoming: &Receiver<SaveRequest>, failed: &impl Fn(String)) {
    while let Ok(first) = incoming.recv() {
        // If several changes are waiting, only the newest of each photo counts.
        let mut waiting = vec![first];
        while let Ok(next) = incoming.try_recv() {
            waiting.retain(|r| r.id != next.id);
            waiting.push(next);
        }
        for request in waiting {
            let SaveRequest { id, photo, edit, history } = &request;
            let saved = store.save(id, photo, edit).and_then(|()| store.save_history(id, history));
            if let Err(e) = saved {
                failed(format!("Your edit could not be saved: {e:#}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Scratch;
    use pm_edit::Settings;

    fn request(photo: &std::path::Path, contrast: f32) -> SaveRequest {
        let settings = Settings { contrast, ..Default::default() };
        SaveRequest {
            id: PhotoId::of(photo).unwrap(),
            photo: photo.to_owned(),
            edit: Edit { settings, snapshots: Vec::new() },
            history: HistoryRecord::default(),
        }
    }

    #[test]
    fn everything_is_on_disk_once_the_saver_is_dropped() {
        let scratch = Scratch::new("saver");
        let store = EditStore::open(scratch.0.join("edits")).unwrap();
        let photos: Vec<_> = (0..5u8).map(|i| scratch.photo(&format!("{i}"), &[i; 100])).collect();
        let saver = Saver::new(store.clone(), |message| panic!("{message}"));
        for step in 1..=50 {
            for photo in &photos {
                saver.save(request(photo, step as f32));
            }
        }
        drop(saver);
        for photo in &photos {
            let saved = store.load(&PhotoId::of(photo).unwrap()).unwrap().unwrap();
            assert_eq!(saved.settings.contrast, 50.0);
        }
    }

    #[test]
    fn a_failure_is_reported() {
        let scratch = Scratch::new("unsaved");
        let folder = scratch.0.join("edits");
        let store = EditStore::open(&folder).unwrap();
        let photo = scratch.photo("a", b"photo");
        std::fs::remove_dir(&folder).unwrap();
        let (send, messages) = channel();
        let saver = Saver::new(store, move |message| drop(send.send(message)));
        saver.save(request(&photo, 0.0));
        drop(saver);
        assert!(messages.recv().unwrap().contains("could not be saved"));
    }
}
