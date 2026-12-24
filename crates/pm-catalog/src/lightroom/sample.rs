//! A small made-up catalog, for trying things without anyone's photos. It goes
//! by the published descriptions of what Lightroom writes.

use std::path::{Path, PathBuf};

use anyhow::Result;
use pm_raw::sample::Sample;
use rusqlite::{Connection, params};

const TABLES: &str = "
    CREATE TABLE Adobe_variablesTable (id_local INTEGER PRIMARY KEY, name, value);
    CREATE TABLE AgLibraryRootFolder (id_local INTEGER PRIMARY KEY, absolutePath, name,
        relativePathFromCatalog);
    CREATE TABLE AgLibraryFolder (id_local INTEGER PRIMARY KEY, pathFromRoot, rootFolder);
    CREATE TABLE AgLibraryFile (id_local INTEGER PRIMARY KEY, baseName, extension, folder,
        idx_filename, sidecarExtensions);
    CREATE TABLE Adobe_images (id_local INTEGER PRIMARY KEY, rootFile, masterImage, copyName,
        rating, pick, colorLabels, orientation, captureTime, developSettingsIDCache, fileFormat);
    CREATE TABLE Adobe_imageDevelopSettings (id_local INTEGER PRIMARY KEY, image, text);
    CREATE TABLE Adobe_AdditionalMetadata (id_local INTEGER PRIMARY KEY, image, xmp);
    CREATE TABLE Adobe_libraryImageDevelopSnapshot (id_local INTEGER PRIMARY KEY, image, name,
        text);
    CREATE TABLE AgLibraryIPTC (id_local INTEGER PRIMARY KEY, image, caption, copyright);
    CREATE TABLE AgLibraryKeyword (id_local INTEGER PRIMARY KEY, name, lc_name, parent,
        genealogy);
    CREATE TABLE AgLibraryKeywordSynonym (id_local INTEGER PRIMARY KEY, keyword, name);
    CREATE TABLE AgLibraryKeywordImage (id_local INTEGER PRIMARY KEY, image, tag);
    CREATE TABLE AgLibraryCollection (id_local INTEGER PRIMARY KEY, creationId, name, parent,
        systemOnly);
    CREATE TABLE AgLibraryCollectionImage (id_local INTEGER PRIMARY KEY, collection, image,
        positionInCollection);
    CREATE TABLE AgLibraryCollectionContent (id_local INTEGER PRIMARY KEY, collection,
        owningModule, content);
    CREATE TABLE AgLibraryFolderStack (id_local INTEGER PRIMARY KEY, collapsed);
    CREATE TABLE AgLibraryFolderStackImage (id_local INTEGER PRIMARY KEY, stack, image, position);
";

/// Text the way newer versions store it.
pub fn packed(text: &str, with_length: bool) -> Result<Vec<u8>> {
    use std::io::Write;
    let mut out = Vec::new();
    if with_length {
        out.extend((text.len() as u32).to_be_bytes());
    }
    let mut zlib = flate2::write::ZlibEncoder::new(&mut out, flate2::Compression::default());
    zlib.write_all(text.as_bytes())?;
    zlib.finish()?;
    Ok(out)
}

/// Three photos in two folders, one of them upright, with a bit of everything.
pub fn catalog(folder: &Path) -> Result<PathBuf> {
    for (seed, name, orientation) in
        [(1, "2026/a/IMG_1.DNG", 1), (2, "2026/a/IMG_2.DNG", 6), (3, "2026/b/IMG_3.DNG", 1)]
    {
        let sample = Sample { seed, orientation, ..Default::default() };
        let file = folder.join("Pictures").join(name);
        std::fs::create_dir_all(file.parent().unwrap_or(folder))?;
        std::fs::write(file, sample.dng())?;
    }
    std::fs::create_dir_all(folder.join("Lightroom"))?;
    let path = folder.join("Lightroom/My photos #1.lrcat");
    let data = Connection::open(&path)?;
    data.execute_batch(TABLES)?;
    let pictures = format!("{}/", folder.join("Pictures").display());
    data.execute("INSERT INTO AgLibraryRootFolder VALUES (1, ?1, 'Pictures', NULL)", [&pictures])?;
    data.execute_batch(
        "INSERT INTO Adobe_variablesTable (name, value) VALUES
            ('Adobe_DBVersion', '1300000'), ('AgLibraryKeyword_rootTagID', '10');
        INSERT INTO AgLibraryRootFolder VALUES (2, '/nowhere/Old drive/', 'Old drive', NULL);
        INSERT INTO AgLibraryFolder VALUES (1, '', 1), (2, '2026/a/', 1), (3, '2026/b/', 1),
            (4, 'x/', 2);
        INSERT INTO AgLibraryFile VALUES
            (1, 'IMG_1', 'DNG', 2, 'IMG_1.DNG', 'xmp'), (2, 'IMG_2', 'DNG', 2, 'IMG_2.DNG', ''),
            (3, 'IMG_3', 'DNG', 3, 'IMG_3.DNG', ''), (4, 'gone', 'CR2', 3, 'gone.CR2', ''),
            (5, 'film', 'MP4', 3, 'film.MP4', ''), (6, 'IMG_1', 'JPG', 2, 'IMG_1.JPG', ''),
            (7, 'far', 'CR2', 4, 'far.CR2', '');
        INSERT INTO Adobe_images VALUES
            (101, 1, NULL, NULL, 4.0, 1.0, 'Red', 'AB', '2026-12-24T10:25:01', 1, 'DNG'),
            (102, 2, NULL, NULL, NULL, 0.0, '', 'BC', '2026-12-24T12:00:00', NULL, 'DNG'),
            (103, 3, NULL, NULL, 2.0, -1.0, 'Mine', 'DA', NULL, NULL, 'DNG'),
            (104, 4, NULL, NULL, 5.0, 0.0, '', 'AB', NULL, NULL, 'RAW'),
            (105, 5, NULL, NULL, 5.0, 0.0, '', NULL, NULL, NULL, 'VIDEO'),
            (106, 6, NULL, NULL, 5.0, 0.0, '', 'AB', NULL, NULL, 'JPG'),
            (107, 7, NULL, NULL, 5.0, 0.0, '', 'AB', NULL, NULL, 'RAW'),
            (111, 1, 101, 'Black and white', 5.0, 0.0, 'Grün', 'AB', NULL, NULL, 'DNG'),
            (112, 1, 101, 'Plain', 0.0, 0.0, '', 'AB', NULL, NULL, 'DNG');
        INSERT INTO Adobe_imageDevelopSettings VALUES
            (1, 101, 's = { Exposure2012 = 0.5, CropLeft = 0.25, CropRight = 1,
                CropTop = 0, CropBottom = 1, Dehaze = 10 }'),
            (2, 101, 's = { Exposure2012 = -3 }'),
            (3, 102, 's = { Exposure2012 = 0, WhiteBalance = \"As Shot\" }'),
            (4, 103, 's = { Vibrance = 20, RetouchInfo = { \"a\", \"b\" } }'),
            (5, 111, 's = { ConvertToGrayscale = true }');
        INSERT INTO Adobe_libraryImageDevelopSnapshot VALUES
            (1, 101, 'Darker', 's = { Exposure2012 = -1 }');
        INSERT INTO AgLibraryIPTC VALUES (1, 101, 'By the lake', '© Me');
        INSERT INTO AgLibraryKeyword VALUES (10, NULL, NULL, NULL, '/210'),
            (11, 'Places', 'places', 10, ''), (12, 'Wellington', 'wellington', 11, ''),
            (13, 'Dogs', 'dogs', 10, '');
        INSERT INTO AgLibraryKeywordSynonym VALUES (1, 12, 'Welly');
        INSERT INTO AgLibraryKeywordImage VALUES (1, 101, 12), (2, 101, 13), (3, 111, 13);
        INSERT INTO AgLibraryCollection VALUES
            (20, 'com.adobe.ag.library.collection', 'quick collection', NULL, 1.0),
            (21, 'com.adobe.ag.library.collection', 'Best', 22, 0.0),
            (22, 'com.adobe.ag.library.group', 'Trips', NULL, 0.0),
            (23, 'com.adobe.ag.library.smart_collection', 'Good ones', NULL, 0.0),
            (24, 'com.adobe.ag.library.smart_collection', 'Lately changed', NULL, 0.0),
            (25, 'com.adobe.ag.print.unsaved', 'print', NULL, 1.0);
        INSERT INTO AgLibraryCollectionImage VALUES (1, 21, 101, 1), (2, 21, 111, 2),
            (3, 21, 104, 3), (4, 20, 102, 1);
        INSERT INTO AgLibraryCollectionContent VALUES
            (1, 23, 'ag.library.smart_collection', 's = { { criteria = \"rating\",
                operation = \">\", value = 3, value2 = 0 }, { criteria = \"pick\",
                operation = \"==\", value = 1 }, combine = \"intersect\" }'),
            (2, 24, 'ag.library.smart_collection', 's = { { criteria = \"touchTime\",
                operation = \"inLast\", value = 1, value_units = \"months\" } }');
        INSERT INTO AgLibraryFolderStack VALUES (30, 1);
        INSERT INTO AgLibraryFolderStackImage VALUES (1, 30, 101, 2), (2, 30, 102, 1);",
    )?;
    // Longer texts are packed in newer versions.
    let title = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
        xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description
        xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title><rdf:Alt><rdf:li>Still water</rdf:li>
        </rdf:Alt></dc:title></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    data.execute(
        "INSERT INTO Adobe_AdditionalMetadata VALUES (7, 101, ?1)",
        [packed(title, true)?],
    )?;
    let text = "s = { Contrast2012 = 15 }";
    data.execute(
        "UPDATE Adobe_imageDevelopSettings SET text = ?1 WHERE id_local = 3",
        params![packed(text, true)?],
    )?;
    Ok(path)
}
