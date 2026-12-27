//! Windows's own fonts, which fontconfig finds on a headset.

use cosmic_text::fontdb::{Database, Family, ID, Query, Source};
use std::path::PathBuf;
use std::sync::LazyLock;

/// Every font installed, read once.
static INSTALLED: LazyLock<Database> = LazyLock::new(|| {
    let mut db = Database::new();
    db.load_system_fonts();
    db
});

/// The file `name` in Windows's own Fonts folder.
pub fn file(name: &str) -> Option<PathBuf> {
    let windows = std::env::var_os("SystemRoot")?;
    let path = PathBuf::from(windows).join("Fonts").join(name);
    path.is_file().then_some(path)
}

/// The face of `family` in the font file `name`, and that file's bytes, kept
/// for good.
pub fn face(name: &str, family: &str) -> Option<(&'static [u8], u32)> {
    let mut db = Database::new();
    db.load_font_file(file(name)?).ok()?;
    let id = db
        .faces()
        .find(|f| f.families.iter().any(|(n, _)| n == family))?
        .id;
    // SAFETY: Windows keeps its own fonts from being changed while they are
    // in use.
    let (data, index) = unsafe { db.make_shared_face_data(id) }?;
    let data: &'static _ = Box::leak(Box::new(data));
    Some(((**data).as_ref(), index))
}

/// The file of the installed font of family `name`.
pub fn installed(name: &str) -> Option<PathBuf> {
    let id = INSTALLED.query(&Query {
        families: &[Family::Name(name)],
        ..Query::default()
    });
    path_of(id.or_else(|| {
        // The query minds capitals, which subtitles don't.
        INSTALLED
            .faces()
            .find(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
            .map(|f| f.id)
    })?)
}

fn path_of(id: ID) -> Option<PathBuf> {
    match &INSTALLED.face(id)?.source {
        Source::File(path) | Source::SharedFile(path, _) => Some(path.clone()),
        Source::Binary(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_fonts_are_found_by_family() {
        assert!(installed("Arial").is_some_and(|p| p.ends_with("arial.ttf")));
        assert_eq!(installed("arial"), installed("Arial"));
        assert_eq!(installed("No Such Font"), None);
        let (data, _) = face("arial.ttf", "Arial").unwrap();
        assert!(data.len() > 100_000);
        assert!(face("arial.ttf", "Segoe UI").is_none());
    }
}
