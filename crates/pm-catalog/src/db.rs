//! The catalog on disk.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use pm_edit::{History, HistoryRecord};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, config::DbConfig, params};

use crate::Edit;
use crate::edit::EditRecord;
use crate::ids::{CollectionId, ContentId, FileId, FolderId, KeywordId, PhotoId, StackId};
use crate::library::{
    Collection, Exported, Facts, File, Flag, Keyword, Kind, Label, Library, Looked, Photo, Stamp,
    Upkeep, Words, Write,
};

/// The layout below. Raise it, and add a step to `upgrade`, whenever it changes.
const LAYOUT: i64 = 4;
/// How long to wait for another program that holds on to the catalog. A test does just that.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 5000 });

const TABLES: &str = "
CREATE TABLE folders(id INTEGER PRIMARY KEY, path TEXT NOT NULL) STRICT;
CREATE TABLE files(
    id INTEGER PRIMARY KEY, folder INTEGER NOT NULL, name TEXT NOT NULL,
    size INTEGER NOT NULL, modified INTEGER NOT NULL, content BLOB NOT NULL,
    taken INTEGER, camera TEXT NOT NULL, lens TEXT NOT NULL,
    iso INTEGER, shutter REAL, aperture REAL, focal REAL,
    width INTEGER NOT NULL, height INTEGER NOT NULL,
    added INTEGER NOT NULL, import INTEGER NOT NULL
) STRICT;
CREATE TABLE photos(
    id INTEGER PRIMARY KEY, file INTEGER NOT NULL, copy INTEGER NOT NULL,
    rating INTEGER NOT NULL, flag INTEGER NOT NULL, label INTEGER NOT NULL,
    title TEXT NOT NULL, caption TEXT NOT NULL, creator TEXT NOT NULL,
    copyright TEXT NOT NULL, copy_name TEXT NOT NULL,
    keywords TEXT NOT NULL,         -- numbers with spaces between them
    stack INTEGER, place INTEGER NOT NULL,
    saved INTEGER NOT NULL, look INTEGER NOT NULL, edited INTEGER NOT NULL,
    removed INTEGER NOT NULL
) STRICT;
CREATE TABLE edits(
    photo INTEGER PRIMARY KEY, process INTEGER NOT NULL,
    settings TEXT NOT NULL, snapshots TEXT NOT NULL, history TEXT NOT NULL
) STRICT;
CREATE TABLE collections(
    id INTEGER PRIMARY KEY, parent INTEGER, name TEXT NOT NULL,
    kind TEXT NOT NULL, rules TEXT NOT NULL
) STRICT;
CREATE TABLE items(
    collection INTEGER NOT NULL, photo INTEGER NOT NULL, PRIMARY KEY(collection, photo)
) STRICT, WITHOUT ROWID;
CREATE TABLE keywords(
    id INTEGER PRIMARY KEY, parent INTEGER, name TEXT NOT NULL, synonyms TEXT NOT NULL
) STRICT;
CREATE TABLE open_stacks(id INTEGER PRIMARY KEY) STRICT;
CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
";

/// New in the second layout.
const LOOKED: &str = "
CREATE TABLE looked(
    file INTEGER PRIMARY KEY, content BLOB NOT NULL, version INTEGER NOT NULL,
    sharp INTEGER, faces INTEGER NOT NULL, closed INTEGER NOT NULL, look BLOB NOT NULL
) STRICT;
";

/// New in the third layout: which looks were not given to a photo by itself, and
/// which photo each exported file was made from.
const MADE: &str = "
ALTER TABLE photos ADD COLUMN arrived INTEGER NOT NULL DEFAULT 0;
ALTER TABLE photos ADD COLUMN made INTEGER NOT NULL DEFAULT 0;
CREATE TABLE exported(
    path TEXT PRIMARY KEY, photo INTEGER NOT NULL, look INTEGER NOT NULL,
    naming TEXT NOT NULL, kind TEXT NOT NULL, at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
";

/// New in the fourth layout: whether exported files keep up with their photos, how to make
/// them again, and by what to tell if something else has changed them.
const KEPT_UP: &str = "
ALTER TABLE exported ADD COLUMN upkeep INTEGER NOT NULL DEFAULT 0;
ALTER TABLE exported ADD COLUMN options INTEGER NOT NULL DEFAULT 0;
ALTER TABLE exported ADD COLUMN size INTEGER NOT NULL DEFAULT 0;
ALTER TABLE exported ADD COLUMN modified INTEGER NOT NULL DEFAULT 0;
ALTER TABLE exported ADD COLUMN beside_size INTEGER NOT NULL DEFAULT 0;
ALTER TABLE exported ADD COLUMN beside_modified INTEGER NOT NULL DEFAULT 0;
";

/// Brings an older catalog up to date, or leaves it as it was if that fails.
fn upgrade(connection: &Connection, from: i64) -> Result<()> {
    let steps = [TABLES, LOOKED, MADE, KEPT_UP];
    let steps = steps[from as usize..].concat();
    connection
        .execute_batch(&format!("BEGIN;{steps}PRAGMA user_version = {LAYOUT};COMMIT;"))
        .inspect_err(|_| _ = connection.execute_batch("ROLLBACK"))
        .context("the catalog could not be brought up to date")
}

/// Opens the catalog for writing, and brings its layout up to date.
pub fn open(path: &Path) -> Result<Connection> {
    let connection = Connection::open(path)
        .with_context(|| format!("the catalog {} could not be opened", path.display()))?;
    // Closing a damaged catalog would throw away the log with the newest changes.
    tidy_on_close(&connection, false)?;
    // Every finished change survives the app being killed, and with `FULL` also
    // a power cut. Reading and writing do not hold each other up.
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    connection.busy_timeout(PATIENCE)?;
    let layout: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match layout {
        LAYOUT => {}
        0..LAYOUT => upgrade(&connection, layout)?,
        _ => bail!("the catalog was made by a newer version of PhotoMagic"),
    }
    Ok(connection)
}

/// Whether closing the catalog folds its log into it. Only for one that turned
/// out to be in good order.
pub fn tidy_on_close(connection: &Connection, on: bool) -> Result<()> {
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, !on)?;
    Ok(())
}

/// Opens the catalog for reading only, next to the one that writes.
pub fn open_reader(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags).context("cannot read the catalog")?;
    connection.busy_timeout(PATIENCE)?;
    Ok(connection)
}

fn flag(number: i64) -> Flag {
    match number {
        -1 => Flag::Rejected,
        1 => Flag::Picked,
        _ => Flag::None,
    }
}

fn numbers(text: &str) -> impl Iterator<Item = i64> + '_ {
    text.split_whitespace().filter_map(|n| n.parse().ok())
}

/// Reads everything but the edits.
pub fn load(connection: &Connection) -> Result<Library> {
    let mut library = Library::default();
    let l = &mut library;
    each(connection, "SELECT id, path FROM folders", |r| {
        l.load_folder(FolderId(r.get(0)?), PathBuf::from(r.get::<_, String>(1)?));
        Ok(())
    })?;
    each(
        connection,
        "SELECT id, folder, name, size, modified, content, taken, camera, lens, iso, shutter,
            aperture, focal, width, height, added, import FROM files",
        |r| {
            let text = |i| r.get_ref(i)?.as_str().map_err(rusqlite::Error::from);
            let content = <[u8; 16]>::try_from(r.get_ref(5)?.as_blob()?).unwrap_or_default();
            let facts = Facts {
                size: r.get::<_, i64>(3)? as u64,
                modified: r.get(4)?,
                content: ContentId(content),
                taken: r.get(6)?,
                camera: l.name(text(7)?),
                lens: l.name(text(8)?),
                iso: r.get(9)?,
                shutter: r.get(10)?,
                aperture: r.get(11)?,
                focal: r.get(12)?,
                width: r.get(13)?,
                height: r.get(14)?,
            };
            l.load_file(File {
                id: FileId(r.get(0)?),
                folder: FolderId(r.get(1)?),
                name: text(2)?.into(),
                facts,
                added: r.get(15)?,
                import: r.get(16)?,
                missing: false,
                looked: None,
            });
            Ok(())
        },
    )?;
    each(
        connection,
        "SELECT file, version, sharp, faces, closed, look FROM looked
            JOIN files ON files.id = looked.file AND files.content = looked.content",
        |r| {
            if let Some(file) = l.files.get_mut(&FileId(r.get(0)?)) {
                file.looked = Some(Arc::new(Looked {
                    version: r.get(1)?,
                    sharp: r.get(2)?,
                    faces: r.get(3)?,
                    closed: r.get(4)?,
                    look: r.get_ref(5)?.as_blob()?.into(),
                }));
            }
            Ok(())
        },
    )?;
    each(
        connection,
        "SELECT id, file, copy, rating, flag, label, title, caption, creator, copyright,
            copy_name, keywords, stack, place, saved, look, edited, removed, arrived, made
            FROM photos",
        |r| {
            let text = |i| r.get_ref(i)?.as_str().map_err(rusqlite::Error::from);
            let mut photo = Photo::new(PhotoId(r.get(0)?), FileId(r.get(1)?));
            photo.copy = r.get(2)?;
            photo.rating = r.get(3)?;
            photo.flag = flag(r.get(4)?);
            photo.label = Label::ALL.get(r.get::<_, u8>(5)? as usize).copied().unwrap_or_default();
            photo.words = Words {
                title: text(6)?.into(),
                caption: text(7)?.into(),
                creator: text(8)?.into(),
                copyright: text(9)?.into(),
                copy_name: text(10)?.into(),
            };
            photo.keywords = numbers(text(11)?).map(KeywordId).collect();
            photo.stack = r.get::<_, Option<i64>>(12)?.map(StackId);
            photo.place = r.get(13)?;
            photo.saved = r.get(14)?;
            photo.look = r.get::<_, i64>(15)? as u64;
            photo.edited = r.get(16)?;
            photo.removed = r.get(17)?;
            photo.arrived = r.get::<_, i64>(18)? as u64;
            photo.made = r.get::<_, i64>(19)? as u64;
            l.load_photo(photo);
            Ok(())
        },
    )?;
    each(connection, "SELECT id, parent, name, kind, rules FROM collections", |r| {
        let kind = match r.get_ref(3)?.as_str()? {
            "set" => Kind::Set,
            "smart" => {
                Kind::Smart(serde_json::from_str(r.get_ref(4)?.as_str()?).unwrap_or_default())
            }
            _ => Kind::Manual(BTreeSet::new()),
        };
        let id = CollectionId(r.get(0)?);
        let parent = r.get::<_, Option<i64>>(1)?.map(CollectionId);
        l.collections.insert(id, Collection { id, parent, name: r.get(2)?, kind });
        Ok(())
    })?;
    each(connection, "SELECT collection, photo FROM items", |r| {
        let collection = l.collections.get_mut(&CollectionId(r.get(0)?));
        if let Some(Kind::Manual(items)) = collection.map(|c| &mut c.kind) {
            items.insert(PhotoId(r.get(1)?));
        }
        Ok(())
    })?;
    each(connection, "SELECT id, parent, name, synonyms FROM keywords", |r| {
        let id = KeywordId(r.get(0)?);
        let parent = r.get::<_, Option<i64>>(1)?.map(KeywordId);
        let synonyms = r.get_ref(3)?.as_str()?.lines().map(str::to_owned).collect();
        l.keywords.insert(id, Keyword { id, parent, name: r.get(2)?, synonyms });
        Ok(())
    })?;
    each(
        connection,
        "SELECT path, photo, look, naming, kind, at, upkeep, options, size, modified,
                beside_size, beside_modified
         FROM exported ORDER BY at",
        |r| {
            let naming = l.name(r.get_ref(3)?.as_str()?);
            let kind = l.name(r.get_ref(4)?.as_str()?);
            l.load_exported(Exported {
                path: r.get(0)?,
                photo: PhotoId(r.get(1)?),
                look: r.get::<_, i64>(2)? as u64,
                naming,
                kind,
                at: r.get(5)?,
                upkeep: Upkeep::from_number(r.get(6)?),
                options: r.get::<_, i64>(7)? as u64,
                stamp: Stamp {
                    file: (r.get::<_, i64>(8)? as u64, r.get(9)?),
                    beside: (r.get::<_, i64>(10)? as u64, r.get(11)?),
                },
            });
            Ok(())
        },
    )?;
    each(connection, "SELECT id FROM open_stacks", |r| {
        l.open_stacks.insert(StackId(r.get(0)?));
        Ok(())
    })?;
    each(connection, "SELECT key, value FROM settings", |r| {
        l.settings.insert(r.get(0)?, r.get(1)?);
        Ok(())
    })?;
    library.finish_loading();
    Ok(library)
}

fn each(
    connection: &Connection,
    query: &str,
    mut row: impl FnMut(&Row<'_>) -> rusqlite::Result<()>,
) -> Result<()> {
    let mut statement = connection.prepare(query)?;
    let mut rows = statement.query([])?;
    while let Some(r) = rows.next()? {
        row(r)?;
    }
    Ok(())
}

/// Writes changes as one: either all of them happen or none.
pub fn write(connection: &mut Connection, writes: &[Write]) -> Result<()> {
    let transaction = connection.transaction()?;
    for write in writes {
        write_one(&transaction, write)?;
    }
    transaction.commit()?;
    Ok(())
}

fn write_one(c: &Connection, write: &Write) -> Result<()> {
    let run = |query: &str, values: &[&dyn rusqlite::ToSql]| -> Result<()> {
        c.prepare_cached(query)?.execute(values)?;
        Ok(())
    };
    match write {
        Write::Folder(id, Some(path)) => {
            let path = path.to_string_lossy();
            run("REPLACE INTO folders VALUES(?1, ?2)", params![id.0, path])
        }
        Write::Folder(id, None) => run("DELETE FROM folders WHERE id = ?1", params![id.0]),
        Write::File(file) => {
            let f = &file.facts;
            run(
                "REPLACE INTO files VALUES(
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                params![
                    file.id.0,
                    file.folder.0,
                    file.name,
                    f.size as i64,
                    f.modified,
                    f.content.0,
                    f.taken,
                    f.camera,
                    f.lens,
                    f.iso,
                    f.shutter,
                    f.aperture,
                    f.focal,
                    f.width,
                    f.height,
                    file.added,
                    file.import,
                ],
            )
        }
        Write::Photo(p) => {
            let keywords: Vec<String> = p.keywords.iter().map(|k| k.0.to_string()).collect();
            let flag = match p.flag {
                Flag::Rejected => -1,
                Flag::None => 0,
                Flag::Picked => 1,
            };
            let w = &p.words;
            run(
                "REPLACE INTO photos VALUES(
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20)",
                params![
                    p.id.0,
                    p.file.0,
                    p.copy,
                    p.rating,
                    flag,
                    p.label as i64,
                    w.title,
                    w.caption,
                    w.creator,
                    w.copyright,
                    w.copy_name,
                    keywords.join(" "),
                    p.stack.map(|s| s.0),
                    p.place,
                    p.saved,
                    p.look as i64,
                    p.edited,
                    p.removed,
                    p.arrived as i64,
                    p.made as i64,
                ],
            )
        }
        Write::Collection(id, Some(collection)) => {
            let (kind, rules) = match &collection.kind {
                Kind::Set => ("set", String::new()),
                Kind::Manual(_) => ("manual", String::new()),
                Kind::Smart(rules) => ("smart", serde_json::to_string(rules)?),
            };
            let parent = collection.parent.map(|p| p.0);
            run(
                "REPLACE INTO collections VALUES(?1, ?2, ?3, ?4, ?5)",
                params![id.0, parent, collection.name, kind, rules],
            )
        }
        Write::Collection(id, None) => {
            run("DELETE FROM items WHERE collection = ?1", params![id.0])?;
            run("DELETE FROM collections WHERE id = ?1", params![id.0])
        }
        Write::Items(id, photos, on) => {
            let query = if *on {
                "INSERT OR IGNORE INTO items VALUES(?1, ?2)"
            } else {
                "DELETE FROM items WHERE collection = ?1 AND photo = ?2"
            };
            photos.iter().try_for_each(|photo| run(query, params![id.0, photo.0]))
        }
        Write::Keyword(id, Some(keyword)) => run(
            "REPLACE INTO keywords VALUES(?1, ?2, ?3, ?4)",
            params![id.0, keyword.parent.map(|p| p.0), keyword.name, keyword.synonyms.join("\n")],
        ),
        Write::Keyword(id, None) => run("DELETE FROM keywords WHERE id = ?1", params![id.0]),
        Write::Stack(id, true) => {
            run("INSERT OR IGNORE INTO open_stacks VALUES(?1)", params![id.0])
        }
        Write::Stack(id, false) => run("DELETE FROM open_stacks WHERE id = ?1", params![id.0]),
        Write::Looked(id, content, l) => run(
            "REPLACE INTO looked VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id.0, content.0, l.version, l.sharp, l.faces, l.closed, l.look],
        ),
        Write::Exported(e) => run(
            "REPLACE INTO exported(path, photo, look, naming, kind, at, upkeep, options, size,
                 modified, beside_size, beside_modified)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                e.path,
                e.photo.0,
                e.look as i64,
                e.naming,
                e.kind,
                e.at,
                e.upkeep.number(),
                e.options as i64,
                e.stamp.file.0 as i64,
                e.stamp.file.1,
                e.stamp.beside.0 as i64,
                e.stamp.beside.1,
            ],
        ),
        Write::Setting(key, value) => {
            run("REPLACE INTO settings VALUES(?1, ?2)", params![key, value])
        }
        Write::Edit(id, edit) => {
            let (edit, history) = &**edit;
            let record = EditRecord::new(edit);
            run(
                "REPLACE INTO edits VALUES(?1, ?2, ?3, ?4, ?5)",
                params![
                    id.0,
                    record.process,
                    serde_json::to_string(&record.settings)?,
                    serde_json::to_string(&record.snapshots)?,
                    serde_json::to_string(history)?,
                ],
            )
        }
        Write::CopyEdit(from, to) => run(
            "INSERT OR IGNORE INTO edits
                SELECT ?2, process, settings, snapshots, history FROM edits WHERE photo = ?1",
            params![from.0, to.0],
        ),
        Write::Sync(_) => Ok(()),
    }
}

/// Reads edits, on any thread.
pub struct EditReader(Connection);

impl EditReader {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self(open_reader(path)?))
    }

    /// The photo in this file. A virtual copy never stands for its file.
    pub fn photo_at(&self, path: &Path) -> Result<Option<PhotoId>> {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(None);
        };
        let query = "SELECT photos.id FROM photos
            JOIN files ON files.id = photos.file JOIN folders ON folders.id = files.folder
            WHERE folders.path = ?1 AND files.name = ?2 AND photos.copy = 0";
        let found = self
            .0
            .prepare_cached(query)?
            .query_row(params![folder.to_string_lossy(), name.to_string_lossy()], |r| r.get(0))
            .optional()
            .context("cannot look up a photo")?;
        Ok(found.map(PhotoId))
    }

    /// The saved edit and the steps that led to it, if there are any.
    pub fn read(&self, photo: PhotoId) -> Result<Option<(Edit, Option<History>)>> {
        let query = "SELECT process, settings, snapshots, history FROM edits WHERE photo = ?1";
        let row = self
            .0
            .prepare_cached(query)?
            .query_row([photo.0], |r| {
                let text = |i| r.get::<_, String>(i);
                Ok((r.get::<_, u32>(0)?, text(1)?, text(2)?, text(3)?))
            })
            .optional()
            .context("cannot read this photo's saved edit")?;
        let Some((process, settings, snapshots, history)) = row else { return Ok(None) };
        let edit = EditRecord::from_text(process, &settings, &snapshots)?.edit()?;
        // Losing the steps does not lose any work.
        let history = serde_json::from_str::<HistoryRecord>(&history)
            .ok()
            .and_then(|record| History::from_record(&record, &edit.settings));
        Ok(Some((edit, history)))
    }
}
