//! Opening the catalog, writing to it in the background, and keeping backups.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::Connection;

use crate::library::{Library, Write};
use crate::time::{Civil, DAY, now_here};
use crate::{db, time};

/// Enough changes for one go. The rest follow right after.
const MOST_AT_ONCE: usize = 20_000;

/// How often to say that nothing can be saved, for as long as that is so.
const REMIND: Duration = Duration::from_secs(60);

/// Why nothing can be saved at the moment.
type Trouble = Arc<Mutex<Option<String>>>;

/// Writes changes on its own thread, so a slow disk never holds up the
/// interface. Dropping it waits until everything has been written.
pub struct Catalog {
    path: PathBuf,
    changes: Option<Sender<Vec<Write>>>,
    thread: Option<JoinHandle<()>>,
    trouble: Trouble,
    /// Keeps a second copy of the app from changing the same catalog.
    _lock: fs::File,
}

/// The name of the catalog in the data folder.
pub const CATALOG: &str = "catalog.db";

/// What `Catalog::open` found.
pub struct Opened {
    pub catalog: Catalog,
    pub library: Library,
    /// Something the user should know, such as that a backup was needed.
    pub notice: Option<String>,
}

impl Catalog {
    /// Opens or creates the catalog in a folder. `failed` is called with a
    /// message if something could not be saved.
    pub fn open(folder: &Path, failed: impl Fn(String) + Send + 'static) -> Result<Opened> {
        fs::create_dir_all(folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let lock = fs::File::create(folder.join("catalog.lock"))?;
        if let Err(fs::TryLockError::WouldBlock) = lock.try_lock() {
            bail!("PhotoMagic is already open. Close it before opening it again.");
        }
        let path = folder.join(CATALOG);
        let read = || {
            let connection = db::open(&path)?;
            let library = db::load(&connection)?;
            db::tidy_on_close(&connection, true)?;
            Ok((connection, library))
        };
        let mut notice = None;
        // SQLite would take an emptied file for a new catalog.
        let emptied = fs::metadata(&path).is_ok_and(|m| m.len() == 0);
        if emptied && !backups(folder).is_empty() {
            notice = Some(put_back(folder, &path)?);
        }
        let result = read();
        let (connection, library) = match result {
            Err(e) if is_damaged(&e) => {
                notice = Some(put_back(folder, &path)?);
                read()?
            }
            other => other?,
        };
        let (changes, incoming) = channel();
        let trouble = Trouble::default();
        let writer = Writer { connection, trouble: trouble.clone(), failed: Box::new(failed) };
        let thread = std::thread::Builder::new()
            .name("catalog".into())
            .spawn(move || writer.run(&incoming))?;
        let (changes, thread) = (Some(changes), Some(thread));
        let catalog = Self { path, changes, thread, trouble, _lock: lock };
        Ok(Opened { catalog, library, notice })
    }

    pub fn write(&self, changes: Vec<Write>) {
        if let (Some(sender), false) = (&self.changes, changes.is_empty()) {
            let _ = sender.send(changes);
        }
    }

    /// Returns once everything so far is on disk, or says why it is not.
    pub fn wait(&self) -> Result<()> {
        let (done, saved) = channel();
        self.write(vec![Write::Sync(done)]);
        saved.recv_timeout(Duration::from_secs(5)).map_err(|_| {
            let trouble = self.trouble.lock().unwrap_or_else(PoisonError::into_inner).clone();
            anyhow!(trouble.unwrap_or_else(|| "the disk does not answer".into()))
        })
    }

    pub fn edits(&self) -> Result<db::EditReader> {
        db::EditReader::open(&self.path)
    }

    /// For opening readers on other threads.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Catalog {
    fn drop(&mut self) {
        self.changes = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the thread that writes needs.
struct Writer {
    connection: Connection,
    trouble: Trouble,
    failed: Box<dyn Fn(String) + Send>,
}

impl Writer {
    fn run(mut self, incoming: &Receiver<Vec<Write>>) {
        let mut waiting: Vec<Write> = Vec::new();
        let mut closing = false;
        let mut told: Option<Instant> = None;
        loop {
            if waiting.is_empty() {
                match incoming.recv() {
                    Ok(changes) => waiting = changes,
                    Err(_) => break,
                }
            } else if !closing {
                // Something went wrong last time. Try again before long.
                match incoming.recv_timeout(Duration::from_secs(2)) {
                    Ok(changes) => waiting.extend(changes),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => closing = true,
                }
            }
            while waiting.len() < MOST_AT_ONCE
                && let Ok(changes) = incoming.try_recv()
            {
                waiting.extend(changes);
            }
            let result = self.write(&mut waiting);
            let trouble = result.err().map(|e| format!("{e:#}"));
            self.trouble.lock().unwrap_or_else(PoisonError::into_inner).clone_from(&trouble);
            let Some(trouble) = trouble else {
                told = None;
                continue;
            };
            if told.is_none_or(|at| at.elapsed() > REMIND) {
                told = Some(Instant::now());
                (self.failed)(format!("Your changes cannot be saved right now: {trouble}"));
            }
            if closing {
                break;
            }
        }
        // Folds the log into the catalog, so that it is a single file again.
        let tidy = "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;";
        let _ = self.connection.execute_batch(tidy);
    }

    /// Writes changes, and leaves those that have to be tried again.
    fn write(&mut self, waiting: &mut Vec<Write>) -> Result<()> {
        match self.attempt(waiting) {
            Ok(()) => {
                waiting.drain(..).for_each(tell);
                return Ok(());
            }
            Err(e) if !is_its_own_fault(&e) => return Err(e),
            Err(_) => {}
        }
        // One of them can never be written. That must not hold up the others.
        let mut lost: Option<(anyhow::Error, usize)> = None;
        let mut all = std::mem::take(waiting).into_iter();
        let mut result = Ok(());
        while let Some(write) = all.next() {
            match self.attempt(std::slice::from_ref(&write)) {
                // Whoever waits for it deletes originals once they are sure.
                Ok(()) if lost.is_none() => tell(write),
                Ok(()) => {}
                Err(e) if is_its_own_fault(&e) => lost.get_or_insert((e, 0)).1 += 1,
                Err(e) => {
                    waiting.push(write);
                    waiting.extend(all.by_ref());
                    result = Err(e);
                }
            }
        }
        if let Some((e, count)) = lost {
            let what = if count == 1 { "1 change" } else { "Some changes" };
            (self.failed)(format!("{what} could not be saved: {e:#}"));
        }
        result
    }

    /// If this thread ended, everything from then on would be lost without a word.
    fn attempt(&mut self, writes: &[Write]) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| db::write(&mut self.connection, writes)))
            .unwrap_or_else(|_| Err(anyhow!("PhotoMagic made a mistake")))
    }
}

fn tell(write: Write) {
    if let Write::Sync(done) = write {
        let _ = done.send(());
    }
}

fn code(error: &anyhow::Error) -> Option<rusqlite::ErrorCode> {
    let code = |e: &rusqlite::Error| e.sqlite_error_code();
    error.chain().find_map(|e| e.downcast_ref::<rusqlite::Error>().and_then(code))
}

/// Whether a change itself is wrong, so that trying again is of no use. Anything about
/// the disk or another program may well pass.
fn is_its_own_fault(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode as Code;
    let is_wrong = |code| {
        matches!(
            code,
            Code::ConstraintViolation
                | Code::TypeMismatch
                | Code::TooBig
                | Code::ParameterOutOfRange
        )
    };
    code(error).is_none_or(is_wrong)
}

fn is_damaged(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode as Code;
    matches!(code(error), Some(Code::DatabaseCorrupt | Code::NotADatabase))
}

fn backup_folder(folder: &Path) -> PathBuf {
    folder.join("Backups")
}

/// Backups with the time each was made, the newest first.
fn backups(folder: &Path) -> Vec<(i64, PathBuf)> {
    let entries = fs::read_dir(backup_folder(folder)).into_iter().flatten().flatten();
    let mut found: Vec<_> = entries
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?.strip_suffix(".db")?;
            Some((Civil::parse(name)?.seconds(), path))
        })
        .collect();
    found.sort_unstable();
    found.reverse();
    found
}

fn check(path: &Path) -> Result<()> {
    let connection = db::open_reader(path)?;
    let answer: String = connection.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if answer != "ok" {
        bail!("the backup is damaged: {answer}");
    }
    Ok(())
}

/// Sets a damaged catalog aside and puts the newest good backup in its place.
fn put_back(folder: &Path, path: &Path) -> Result<String> {
    let aside = folder.join(format!("catalog damaged {}.db", file_time(now_here())));
    fs::rename(path, &aside).context("the damaged catalog cannot be set aside")?;
    let with = |path: &Path, end: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        PathBuf::from(name)
    };
    // The newest changes are in here, so it is kept along with the catalog. It
    // must not be left behind either, or it would be applied to the backup.
    let log = with(path, "-wal");
    if log.exists() {
        fs::rename(&log, with(&aside, "-wal")).context("the newest changes cannot be set aside")?;
    }
    let _ = fs::remove_file(with(path, "-shm"));
    for (time, backup) in backups(folder) {
        if check(&backup).is_ok() {
            fs::copy(&backup, path).context("the backup could not be put back")?;
            let when = Civil::from_seconds(time).read_out();
            return Ok(format!(
                "The catalog was damaged, so the backup from {when} was put back. The damaged one \
                 was kept."
            ));
        }
    }
    Ok("The catalog was damaged and there was no backup, so a new one was started. The damaged \
        one was kept."
        .into())
}

/// A time that sorts by itself and is allowed in file names everywhere.
fn file_time(time: i64) -> String {
    let civil = Civil::from_seconds(time);
    let Civil { hour, minute, second, .. } = civil;
    format!("{} {hour:02}.{minute:02}.{second:02}", civil.day_text())
}

/// Makes a backup if the last one is more than a day old, or at once if `now`
/// is set. Returns the new file. Takes a while, so call it in the background.
/// A catalog without photos does not use up the day's backup.
pub fn back_up(catalog: &Path, at_once: bool) -> Result<Option<PathBuf>> {
    let folder = catalog.parent().context("the catalog has no folder")?;
    let time = now_here();
    let last = backups(folder).first().map(|b| b.0);
    if !at_once && last.is_some_and(|last| (0..DAY).contains(&(time - last))) {
        return Ok(None);
    }
    let is_empty = || -> Result<bool> {
        let photos = "SELECT NOT EXISTS(SELECT 1 FROM photos)";
        Ok(db::open_reader(catalog)?.query_row(photos, [], |r| r.get(0))?)
    };
    if !at_once && is_empty()? {
        return Ok(None);
    }
    let into = backup_folder(folder);
    fs::create_dir_all(&into)?;
    let partial = into.join(format!("partial-{}.tmp", std::process::id()));
    let _ = fs::remove_file(&partial);
    let make = || -> Result<()> {
        let connection = db::open_reader(catalog)?;
        connection.execute("VACUUM INTO ?1", [partial.to_string_lossy()])?;
        check(&partial)?;
        // Windows does this only for a file that may be written to.
        fs::OpenOptions::new().write(true).open(&partial)?.sync_all()?;
        Ok(())
    };
    let done = into.join(format!("{}.db", file_time(time)));
    let made = make().and_then(|()| Ok(fs::rename(&partial, &done)?));
    if let Err(e) = made {
        let _ = fs::remove_file(&partial);
        return Err(e.context("the catalog could not be backed up"));
    }
    let all = backups(folder);
    for old in superfluous(&all.iter().map(|b| b.0).collect::<Vec<_>>()) {
        let _ = fs::remove_file(&all[old].1);
    }
    Ok(Some(done))
}

/// Which of the backups, newest first, are no longer needed: all but the last
/// seven and one for each of the last twelve months.
fn superfluous(times: &[i64]) -> Vec<usize> {
    const DAYS: usize = 7;
    const MONTHS: usize = 12;
    let month = |time: i64| {
        let civil = Civil::from_seconds(time);
        (civil.year, civil.month)
    };
    let mut months: Vec<_> = Vec::new();
    let mut gone = Vec::new();
    for (i, time) in times.iter().enumerate() {
        let new = !months.contains(&month(*time));
        if new {
            months.push(month(*time));
        }
        if i >= DAYS && !(new && months.len() <= MONTHS) {
            gone.push(i);
        }
    }
    gone
}

/// Writes a file so that it is always either the old version or the new one,
/// even if the app or the computer stops half way.
pub fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_data()?;
        fs::rename(&temporary, path)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&temporary);
        anyhow::Error::from(e).context(format!("cannot write {}", path.display()))
    })
}

fn variable(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The usual place for an app's data on this system.
pub fn data_folder() -> Result<PathBuf> {
    // For tests, and for anyone who wants to keep it elsewhere.
    if let Some(folder) = variable("PHOTOMAGIC_DATA") {
        return Ok(folder);
    }
    let base = if cfg!(windows) {
        variable("APPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        variable("XDG_DATA_HOME").or_else(|| Some(variable("HOME")?.join(".local/share")))
    };
    Ok(base.context("this account has no home folder")?.join("PhotoMagic"))
}

/// Where things go that can be made again. With data kept somewhere special,
/// they go there too.
pub fn cache_folder(data: &Path) -> PathBuf {
    let usual =
        data_folder().is_ok_and(|usual| usual == data) && variable("PHOTOMAGIC_DATA").is_none();
    let base = if !usual {
        None
    } else if cfg!(windows) {
        variable("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Caches"))
    } else {
        variable("XDG_CACHE_HOME").or_else(|| Some(variable("HOME")?.join(".cache")))
    };
    base.map_or_else(|| data.join("Cache"), |base| base.join("PhotoMagic"))
}

/// Whether a moment was less than so many days ago.
pub fn within_days(moment: i64, days: i64) -> bool {
    time::now() - moment < days * DAY
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn a_failed_write_leaves_nothing_behind() {
        let scratch = Scratch::new("failed");
        // A folder in the way makes the final rename fail.
        let target = scratch.0.join("edit.json");
        fs::create_dir_all(target.join("inside")).unwrap();
        assert!(write_whole(&target, b"text").is_err());
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    }

    #[test]
    fn a_week_of_backups_and_a_year_of_months_are_kept() {
        let today = Civil::date(2026, 12, 24).seconds();
        let mut times: Vec<i64> = Vec::new();
        // One a day for two years, thinned out every time as the app would.
        for day in (0..730).rev() {
            times.insert(0, today - day * DAY);
            let gone = superfluous(&times);
            let mut at = 0;
            times.retain(|_| {
                at += 1;
                !gone.contains(&(at - 1))
            });
        }
        assert!((0..7).all(|i| times[i] == today - i as i64 * DAY));
        assert!((17..=19).contains(&times.len()), "{} backups", times.len());
        assert!(today - times[times.len() - 1] > 300 * DAY);
    }
}
