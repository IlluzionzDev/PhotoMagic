//! Pictures of photos, kept so that they do not have to be made again. Nothing
//! is lost if they are deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::PhotoId;
use crate::time::now;

/// A thumbnail, as a JPEG that fills a square.
#[derive(Clone, Debug, PartialEq)]
pub struct Small {
    /// The settings it was made with: see [`crate::look_of`].
    pub look: u64,
    /// The photo's true width over height.
    pub aspect: f32,
    pub jpeg: Vec<u8>,
}

const TABLE: &str = "
CREATE TABLE IF NOT EXISTS previews(
    photo INTEGER NOT NULL, large INTEGER NOT NULL, look INTEGER NOT NULL,
    aspect REAL NOT NULL, made INTEGER NOT NULL, jpeg BLOB NOT NULL,
    PRIMARY KEY(photo, large)
) STRICT;";

pub struct PreviewCache {
    path: PathBuf,
    writer: Mutex<Connection>,
    /// Connections for reading that nobody is using at the moment.
    idle: Mutex<Vec<Connection>>,
}

fn connect(path: &Path) -> Result<Connection> {
    let connection = Connection::open(path)?;
    // Larger pages suit pictures. Safety is not worth waiting for here.
    connection.execute_batch(
        "PRAGMA page_size = 16384; PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;
         PRAGMA synchronous = OFF;",
    )?;
    connection.busy_timeout(std::time::Duration::from_secs(2))?;
    connection.execute_batch(TABLE)?;
    connection.prepare("SELECT photo, large, look, aspect, made, jpeg FROM previews")?;
    Ok(connection)
}

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Whatever went wrong elsewhere, these are still fine to use.
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl PreviewCache {
    /// A damaged cache is thrown away.
    pub fn open(folder: &Path) -> Result<Self> {
        std::fs::create_dir_all(folder)?;
        let path = folder.join("previews.db");
        let writer = connect(&path).or_else(|_| {
            for end in ["", "-wal", "-shm"] {
                let mut name = path.clone().into_os_string();
                name.push(end);
                let _ = std::fs::remove_file(name);
            }
            connect(&path)
        })?;
        Ok(Self { path, writer: Mutex::new(writer), idle: Mutex::default() })
    }

    fn read<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
        let idle = hold(&self.idle).pop();
        let connection = idle.or_else(|| crate::db::open_reader(&self.path).ok())?;
        let result = read(&connection).ok();
        hold(&self.idle).push(connection);
        result
    }

    /// The thumbnail that was made last, perhaps with older settings.
    pub fn small(&self, photo: PhotoId) -> Option<Small> {
        let query = "SELECT look, aspect, jpeg FROM previews WHERE photo = ?1 AND large = 0";
        self.read(|c| {
            let row = |r: &rusqlite::Row<'_>| {
                let look = r.get::<_, i64>(0)? as u64;
                Ok(Small { look, aspect: r.get(1)?, jpeg: r.get(2)? })
            };
            c.prepare_cached(query)?.query_row([photo.0], row).optional()
        })?
    }

    /// The photos that have a thumbnail, whatever settings it shows.
    pub fn with_small(&self) -> HashSet<PhotoId> {
        self.read(|c| {
            let mut query = c.prepare("SELECT photo FROM previews WHERE large = 0")?;
            query.query_map([], |r| r.get(0).map(PhotoId))?.collect()
        })
        .unwrap_or_default()
    }

    /// A picture to fill the screen with, if there is one with these settings.
    pub fn large(&self, photo: PhotoId, look: u64) -> Option<Vec<u8>> {
        let query = "SELECT jpeg FROM previews WHERE photo = ?1 AND large = 1 AND look = ?2";
        self.read(|c| {
            c.prepare_cached(query)?
                .query_row(params![photo.0, look as i64], |r| r.get(0))
                .optional()
        })?
    }

    /// Not being able to keep a picture is no reason to stop.
    pub fn keep(&self, photo: PhotoId, picture: &Small, large: bool) {
        let _ = hold(&self.writer)
            .prepare_cached("REPLACE INTO previews VALUES(?1, ?2, ?3, ?4, ?5, ?6)")
            .and_then(|mut s| {
                let (look, aspect) = (picture.look as i64, picture.aspect);
                s.execute(params![photo.0, large, look, aspect, now(), picture.jpeg])
            });
    }

    pub fn bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map_or(0, |m| m.len())
    }

    /// Deletes the pictures made longest ago until the rest fits. Large ones go
    /// first, as they take ten times the space.
    pub fn trim(&self, most: u64) -> Result<()> {
        for large in [true, false] {
            while self.bytes() > most {
                let connection = hold(&self.writer);
                let gone = connection.execute(
                    "DELETE FROM previews WHERE rowid IN (
                        SELECT rowid FROM previews WHERE large = ?1 ORDER BY made LIMIT 500)",
                    [large],
                )?;
                // Gives back one page for every row it returns.
                let mut vacuum = connection.prepare("PRAGMA incremental_vacuum")?;
                let mut pages = vacuum.query([])?;
                while pages.next()?.is_some() {}
                drop(pages);
                drop(vacuum);
                connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
                if gone == 0 {
                    break;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn pictures_are_kept_until_there_is_no_room() {
        let scratch = Scratch::new("previews");
        let cache = PreviewCache::open(&scratch.0).unwrap();
        let picture = |look| Small { look, aspect: 1.5, jpeg: vec![7; 40_000] };
        for i in 0..1200 {
            cache.keep(PhotoId(i), &picture(5), false);
        }
        cache.keep(PhotoId(1), &picture(6), true);
        assert_eq!(cache.small(PhotoId(1)), Some(picture(5)));
        assert_eq!(cache.small(PhotoId(5000)), None);
        assert!(cache.large(PhotoId(1), 6).is_some());
        assert!(cache.large(PhotoId(1), 5).is_none(), "older settings are no use at this size");
        cache.keep(PhotoId(1), &picture(9), false);
        assert_eq!(cache.small(PhotoId(1)).unwrap().look, 9);
        cache.trim(30_000_000).unwrap();
        assert!(cache.bytes() <= 30_000_000);
        assert!(cache.large(PhotoId(1), 6).is_none());
        let left = (0..1200).filter(|i| cache.small(PhotoId(*i)).is_some()).count();
        assert!((200..=700).contains(&left), "{left} left");
    }

    #[test]
    fn a_damaged_cache_starts_afresh() {
        let scratch = Scratch::new("previews-damaged");
        scratch.file("previews.db", &[1; 50_000]);
        let cache = PreviewCache::open(&scratch.0).unwrap();
        cache.keep(PhotoId(1), &Small { look: 0, aspect: 1.0, jpeg: vec![1] }, false);
        assert!(cache.small(PhotoId(1)).is_some());
    }
}
