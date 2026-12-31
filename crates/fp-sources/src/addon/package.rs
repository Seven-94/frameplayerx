//! An add-on as it is given out: a zip, or a folder while it is being
//! written, with `addon.json` and `source.js` in it, and its texts in other
//! languages in `translations`.

use super::reach::Site;
use crate::error::{Error, Result};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// The format this version reads.
pub const FORMAT: u32 = 1;

const MANIFEST: &str = "addon.json";
const SCRIPT: &str = "source.js";
const TRANSLATIONS: &str = "translations";
/// The largest zip taken, and the largest file read in one.
const MAX_ZIP: u64 = 16 << 20;
const MAX_FILE: u64 = 4 << 20;

/// How what an add-on has is browsed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Folder by folder.
    #[default]
    Folders,
    /// As a media server's films and series ([`crate::Catalog`]).
    Media,
}

/// Text an add-on shows: the same in every language, or one for each.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub enum Text {
    Same(String),
    Each(BTreeMap<String, String>),
}

impl From<String> for Text {
    fn from(text: String) -> Text {
        Text::Same(text)
    }
}

impl Text {
    /// In `language`, else in English, else in whichever there is.
    pub fn get(&self, language: &str) -> &str {
        match self {
            Text::Same(text) => text,
            Text::Each(each) => each
                .get(language)
                .or_else(|| each.get("en"))
                .or_else(|| each.values().next())
                .map_or("", String::as_str),
        }
    }

    /// `%key%` becomes what the translations have for that key, or the key
    /// when they have nothing.
    fn translate(&mut self, texts: &Translations) {
        let Text::Same(said) = self else {
            return;
        };
        let key = said.strip_prefix('%').and_then(|s| s.strip_suffix('%'));
        let Some(key) = key.filter(|k| !k.is_empty()) else {
            return;
        };
        let each: BTreeMap<String, String> = texts
            .0
            .iter()
            .filter_map(|(language, t)| Some((language.clone(), t.get(key)?.clone())))
            .collect();
        *self = match each.is_empty() {
            true => Text::Same(key.to_string()),
            false => Text::Each(each),
        };
    }
}

/// The texts in `translations`: by language, then by key.
#[derive(Clone, Debug, Default)]
struct Translations(BTreeMap<String, BTreeMap<String, String>>);

impl Translations {
    /// Of the files there, each with the language it is named after.
    fn read(files: Vec<(String, String)>) -> std::result::Result<Translations, String> {
        let mut texts = BTreeMap::new();
        for (language, json) in files {
            let read = serde_json::from_str(without_mark(&json))
                .map_err(|e| format!("{TRANSLATIONS}/{language}.json: {e}"))?;
            texts.insert(language, read);
        }
        Ok(Translations(texts))
    }

    fn get(&self, language: &str, key: &str) -> Option<&str> {
        let of = |language| self.0.get(language)?.get(key);
        of(language)
            .or_else(|| of("en"))
            .or_else(|| self.0.values().find_map(|t| t.get(key)))
            .map(String::as_str)
    }
}

/// Without the mark some editors begin a file with.
fn without_mark(json: &str) -> &str {
    json.trim_start_matches('\u{feff}')
}

/// What kind of field a setting gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind {
    Text,
    Password,
    /// A server's address, which the add-on may then contact.
    Address,
    Switch,
    Choice,
}

/// One of the values a [`FieldKind::Choice`] offers.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "ChoiceSaid")]
pub struct Choice {
    pub value: String,
    pub label: Text,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ChoiceSaid {
    Value(String),
    Labelled { value: String, label: Text },
}

impl From<ChoiceSaid> for Choice {
    fn from(said: ChoiceSaid) -> Choice {
        match said {
            ChoiceSaid::Value(value) => Choice {
                label: Text::Same(value.clone()),
                value,
            },
            ChoiceSaid::Labelled { value, label } => Choice { value, label },
        }
    }
}

/// A setting the add-on asks for when it is added.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Field {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: FieldKind,
    pub label: Text,
    #[serde(default)]
    pub help: Option<Text>,
    /// Shown in the field while it is empty.
    #[serde(default)]
    pub hint: Option<Text>,
    #[serde(default)]
    pub required: bool,
    /// Takes several values, one to a row.
    #[serde(default)]
    pub many: bool,
    #[serde(default)]
    pub options: Vec<Choice>,
    #[serde(default)]
    pub default: Option<Value>,
}

impl Field {
    /// The values of the field in `settings`, without the empty ones.
    pub fn texts<'a>(&self, settings: &'a Map<String, Value>) -> Vec<&'a str> {
        let filled = |v: &'a Value| v.as_str().map(str::trim).filter(|t| !t.is_empty());
        match settings.get(&self.id) {
            Some(Value::Array(rows)) => rows.iter().filter_map(filled).collect(),
            Some(one) => filled(one).into_iter().collect(),
            None => Vec::new(),
        }
    }
}

/// Why a source can't be saved with the settings as they are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unfinished<'a> {
    /// One that is needed is empty.
    Missing(&'a Field),
    /// What is typed isn't an address.
    NoAddress(&'a Field),
}

/// What `addon.json` says.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub id: String,
    pub name: Text,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub version: String,
    /// Where the author helps with it.
    #[serde(default)]
    pub support: Option<String>,
    /// The sites the script contacts, besides the addresses typed in.
    #[serde(default)]
    pub sites: Vec<Site>,
    /// The script has a `search`.
    #[serde(default)]
    pub search: bool,
    /// The script has `versions`: a film can be played from one of several.
    #[serde(default)]
    pub versions: bool,
    /// What [`AddOnConfig::play_first`] starts as.
    ///
    /// [`AddOnConfig::play_first`]: crate::AddOnConfig::play_first
    #[serde(default, rename = "playFirst")]
    pub play_first: bool,
    #[serde(default)]
    pub settings: Vec<Field>,
}

impl Manifest {
    fn read(json: &str, texts: &Translations) -> std::result::Result<Manifest, String> {
        // A later format may have fields this one can't read.
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let json = without_mark(json);
        let Format { format } =
            serde_json::from_str(json).map_err(|e| format!("{MANIFEST}: {e}"))?;
        if format != FORMAT {
            return Err(format!(
                "{MANIFEST} is in format {format}, and this version reads format {FORMAT}"
            ));
        }
        let mut manifest: Manifest =
            serde_json::from_str(json).map_err(|e| format!("{MANIFEST}: {e}"))?;
        for text in manifest.texts() {
            text.translate(texts);
        }
        manifest.check().map_err(|e| format!("{MANIFEST}: {e}"))?;
        Ok(manifest)
    }

    /// Everything in it that people read.
    fn texts(&mut self) -> impl Iterator<Item = &mut Text> {
        let settings = self.settings.iter_mut().flat_map(|f| {
            std::iter::once(&mut f.label)
                .chain(&mut f.help)
                .chain(&mut f.hint)
                .chain(f.options.iter_mut().map(|o| &mut o.label))
        });
        std::iter::once(&mut self.name).chain(settings)
    }

    fn check(&self) -> std::result::Result<(), String> {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-._".contains(c);
        if !(3..=64).contains(&self.id.len())
            || !self.id.chars().all(plain)
            || !self.id.starts_with(|c: char| c.is_ascii_alphanumeric())
        {
            return Err("the id takes 3 to 64 of a-z, 0-9, \".\", \"-\" and \"_\"".into());
        }
        if self.name.get("en").trim().is_empty() {
            return Err("the name is empty".into());
        }
        let mut seen = Vec::new();
        for field in &self.settings {
            let id = field.id.as_str();
            if id.is_empty() || seen.contains(&id) {
                return Err(format!(
                    "two settings are called \"{id}\", or one has no id"
                ));
            }
            seen.push(id);
            let typed = !matches!(field.kind, FieldKind::Switch | FieldKind::Choice);
            if field.many && !typed {
                return Err(format!("\"{id}\" can't take several values"));
            }
            if field.kind == FieldKind::Choice && field.options.is_empty() {
                return Err(format!("\"{id}\" has no options"));
            }
        }
        Ok(())
    }

    /// The settings as an add-on just added has them.
    pub fn defaults(&self) -> Map<String, Value> {
        self.settings
            .iter()
            .map(|f| {
                let blank = match f.kind {
                    FieldKind::Switch => Value::Bool(false),
                    FieldKind::Choice => Value::String(f.options[0].value.clone()),
                    _ if f.many => Value::Array(vec![Value::String(String::new())]),
                    _ => Value::String(String::new()),
                };
                (
                    f.id.clone(),
                    f.default.clone().filter(|v| f.takes(v)).unwrap_or(blank),
                )
            })
            .collect()
    }

    /// The first setting that has to be seen to in `settings`.
    pub fn unfinished(&self, settings: &Map<String, Value>) -> Option<Unfinished<'_>> {
        self.settings.iter().find_map(|f| {
            let texts = f.texts(settings);
            let typed = !matches!(f.kind, FieldKind::Switch | FieldKind::Choice);
            if typed && f.required && texts.is_empty() {
                return Some(Unfinished::Missing(f));
            }
            let wrong = |t: &&str| super::reach::server(t).is_none();
            (f.kind == FieldKind::Address && texts.iter().any(wrong))
                .then_some(Unfinished::NoAddress(f))
        })
    }

    /// `saved` with what this version of the add-on asks for: a setting it
    /// has had since, or takes another way, gets its default.
    pub fn settled(&self, saved: &Map<String, Value>) -> Map<String, Value> {
        let mut settings = self.defaults();
        for f in &self.settings {
            if let Some(v) = saved.get(&f.id).filter(|v| f.takes(v)) {
                settings.insert(f.id.clone(), v.clone());
            }
        }
        settings
    }
}

impl Field {
    fn takes(&self, value: &Value) -> bool {
        match self.kind {
            FieldKind::Switch => value.is_boolean(),
            FieldKind::Choice => self.options.iter().any(|o| *value == *o.value),
            _ if self.many => value
                .as_array()
                .is_some_and(|rows| !rows.is_empty() && rows.iter().all(Value::is_string)),
            _ => value.is_string(),
        }
    }
}

/// An add-on in the add-ons folder.
#[derive(Clone, Debug)]
pub struct Package {
    pub manifest: Manifest,
    pub(super) script: Arc<str>,
    texts: Arc<Translations>,
    path: PathBuf,
    stamp: Option<SystemTime>,
}

impl Package {
    /// Reads the add-on in the zip or folder at `path`.
    pub fn read(path: &Path) -> Result<Package> {
        let bad = |reason: String| Error::AddOnFile {
            file: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            reason,
        };
        let stamp = stamp(path);
        let files = match path.is_dir() {
            true => unpacked(path),
            false => unzip(path),
        }
        .map_err(bad)?;
        let texts = Translations::read(files.translations).map_err(bad)?;
        Ok(Package {
            manifest: Manifest::read(&files.manifest, &texts).map_err(bad)?,
            script: files.script.into(),
            texts: Arc::new(texts),
            path: path.to_path_buf(),
            stamp,
        })
    }

    /// Its files are as they were when it was read.
    pub(super) fn is_current(&self) -> bool {
        self.stamp.is_some() && stamp(&self.path) == self.stamp
    }

    /// What the translations have for `key`, as [`Text::get`] chooses.
    pub(super) fn text(&self, language: &str, key: &str) -> Option<&str> {
        self.texts.get(language, key)
    }
}

/// What an add-on's files hold.
struct Files {
    manifest: String,
    script: String,
    /// Each with its language.
    translations: Vec<(String, String)>,
}

/// When the add-on at `path` changed last; `None` when it is gone.
fn stamp(path: &Path) -> Option<SystemTime> {
    let changed = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    if path.is_dir() {
        let translations = path.join(TRANSLATIONS);
        let texts = translated(&translations).into_iter().map(|(_, file)| file);
        let newest = texts.chain([translations]).filter_map(|p| changed(&p));
        newest
            .chain([changed(&path.join(MANIFEST))?, changed(&path.join(SCRIPT))?])
            .max()
    } else {
        changed(path)
    }
}

fn text(file: impl Read, name: &str) -> std::result::Result<String, String> {
    let mut text = String::new();
    let read = file
        .take(MAX_FILE + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{name}: {e}"))?;
    if read as u64 > MAX_FILE {
        return Err(format!("{name} is over {} MB", MAX_FILE >> 20));
    }
    Ok(text)
}

/// The files in the folder `translations`, each with its language.
fn translated(folder: &Path) -> Vec<(String, PathBuf)> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|e| {
            let language = e.file_name().to_str()?.strip_suffix(".json")?.to_string();
            Some((language, e.path()))
        })
        .collect()
}

/// The add-on in the folder at `path`.
fn unpacked(path: &Path) -> std::result::Result<Files, String> {
    let read = |file: &Path, name: &str| {
        let file = std::fs::File::open(file).map_err(|e| format!("{name}: {e}"))?;
        text(file, name)
    };
    let translations = translated(&path.join(TRANSLATIONS))
        .into_iter()
        .map(|(language, file)| {
            let text = read(&file, &format!("{TRANSLATIONS}/{language}.json"))?;
            Ok((language, text))
        })
        .collect::<std::result::Result<_, String>>()?;
    Ok(Files {
        manifest: read(&path.join(MANIFEST), MANIFEST)?,
        script: read(&path.join(SCRIPT), SCRIPT)?,
        translations,
    })
}

/// The add-on in the zip at `path`, whether its files are at the top or in
/// the one folder there, as GitHub's zips have them.
#[cfg(feature = "add-ons")]
fn unzip(path: &Path) -> std::result::Result<Files, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().is_ok_and(|m| m.len() > MAX_ZIP) {
        return Err(format!("it is over {} MB", MAX_ZIP >> 20));
    }
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
    let at = zip
        .file_names()
        .filter_map(|n| Some(n.ok()?.strip_suffix(MANIFEST)?.to_string()))
        .filter(|folder| folder.is_empty() || folder.ends_with('/'))
        .min_by_key(|folder| folder.matches('/').count())
        .ok_or_else(|| format!("there is no {MANIFEST} in it"))?;
    let folder = format!("{at}{TRANSLATIONS}/");
    let languages: Vec<String> = zip
        .file_names()
        .filter_map(|n| Some(n.ok()?.strip_prefix(&folder)?.strip_suffix(".json")?.into()))
        .collect();
    let mut left = MAX_ZIP;
    let mut read = |name: &str| {
        let file = zip
            .by_name(&format!("{at}{name}"))
            .map_err(|e| format!("{name}: {e}"))?;
        let text = text(file, name)?;
        // Little can unpack to a lot.
        left = left
            .checked_sub(text.len() as u64)
            .ok_or_else(|| format!("its files are over {} MB", MAX_ZIP >> 20))?;
        Ok::<_, String>(text)
    };
    Ok(Files {
        manifest: read(MANIFEST)?,
        script: read(SCRIPT)?,
        translations: languages
            .into_iter()
            .map(|language| {
                let text = read(&format!("{TRANSLATIONS}/{language}.json"))?;
                Ok((language, text))
            })
            .collect::<std::result::Result<_, String>>()?,
    })
}

#[cfg(not(feature = "add-ons"))]
fn unzip(_: &Path) -> std::result::Result<Files, String> {
    let _ = MAX_ZIP;
    Err("this version has no add-ons".into())
}

/// The folder people put add-ons in, for every profile.
pub fn folder() -> PathBuf {
    fp_core::dirs::data_dir().join("add-ons")
}

/// The add-ons in `folder`, by name, and why others there can't be read. Of
/// two with one id, the one that changed last.
pub fn installed(folder: &Path) -> (Vec<Package>, Vec<Error>) {
    let mut found: Vec<Package> = Vec::new();
    let mut errors = Vec::new();
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for path in entries.map(|e| e.path()) {
        let zip = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if !(zip || path.join(MANIFEST).is_file()) {
            continue;
        }
        match Package::read(&path) {
            Ok(p) => match found.iter_mut().find(|f| f.manifest.id == p.manifest.id) {
                Some(other) if p.stamp > other.stamp => *other = p,
                Some(_) => {}
                None => found.push(p),
            },
            Err(e) => errors.push(e),
        }
    }
    found.sort_by(|a, b| {
        fp_core::text::natural_cmp(a.manifest.name.get("en"), b.manifest.name.get("en"))
    });
    (found, errors)
}

/// Copies the add-on in the zip at `from` into `folder`, over an earlier
/// version of it that was put there the same way.
pub fn install(from: &Path, folder: &Path) -> Result<Package> {
    let package = Package::read(from)?;
    let to = folder.join(format!("{}.zip", package.manifest.id));
    let same = std::fs::canonicalize(from).ok();
    if same.is_some() && same == std::fs::canonicalize(&to).ok() {
        return Ok(package);
    }
    std::fs::create_dir_all(folder)?;
    fp_core::files::write_atomic(&to, &std::fs::read(from)?)?;
    Package::read(&to)
}
