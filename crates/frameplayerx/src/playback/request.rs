//! What to open, and how.

use crate::services::OpenError;
use fp_core::source::Entry;
use fp_sources::urlutil::last_segment;
use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug, Default)]
pub struct OpenRequest {
    pub location: String,
    /// The title of a disc image, by its
    /// [`DiscTitle::id`](fp_media::info::DiscTitle::id): a video of its own.
    /// `None` is the main one.
    pub disc_title: Option<String>,
    pub source_id: Option<String>,
    /// The browse entry, when opened from a source (carries feed metadata).
    pub entry: Option<Entry>,
    /// The library record's title, when opened from the library.
    pub title: Option<String>,
    /// Start here instead of the saved resume position.
    pub start_at: Option<f64>,
    /// The file as it is, or transcoded by the server.
    pub quality: Quality,
    /// What to ask the server to transcode the file to, by its
    /// [`id`](fp_sources::TranscodeTarget::id): what [`Quality::Transcode`]
    /// names, or what Automatic fell back to.
    pub transcode: Option<String>,
    /// Stable original server track IDs, rather than transcoded stream indexes.
    pub source_audio: Option<String>,
    /// "0" explicitly disables server subtitles.
    pub source_subtitle: Option<String>,
    /// The tracks picked for it, read only when the library has no row that
    /// keeps them.
    pub picked: fp_library::PickedTracks,
    /// Keep the current pause state while changing quality or server tracks.
    pub paused: bool,
    /// Another device cast it: nothing of it is kept, and nothing kept of
    /// the same address is used.
    pub cast: bool,
    /// Set once nobody waits for it to open any more. Only for cast videos:
    /// anything else is tried again another way when it doesn't open.
    pub stop: Arc<AtomicBool>,
}

/// Whether the file plays as it is or the server transcodes it, as the
/// Quality list in the audio and subtitles picker offers them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// The file; when it can't play here, the server transcodes it to the
    /// tallest height it offers, at the data rate that suits it.
    #[default]
    Automatic,
    /// The file, whatever happens.
    Original,
    /// The server transcodes it to what has this
    /// [`id`](fp_sources::TranscodeTarget::id).
    Transcode(String),
}

impl OpenRequest {
    /// Opens the video of a library row.
    pub fn of_record(r: &fp_library::MediaRecord) -> OpenRequest {
        OpenRequest {
            location: r.location.clone(),
            disc_title: r.disc_title.clone(),
            source_id: (!r.source_id.is_empty()
                && !fp_core::local::is_path(&r.location)
                && !r.location.starts_with(fp_core::volume::SCHEME))
            .then(|| r.source_id.clone()),
            entry: None,
            title: Some(r.title.clone()),
            start_at: None,
            ..Default::default()
        }
    }

    /// Opens a media server's `item`, from where the server has it watched to
    /// unless `from_start`.
    pub fn of_item(source: &str, item: &fp_sources::CatalogItem, from_start: bool) -> OpenRequest {
        OpenRequest {
            location: item.location.clone(),
            source_id: Some(source.to_string()),
            entry: Some(item.to_entry()),
            title: None,
            start_at: if from_start {
                Some(0.0)
            } else {
                (item.position > 1.0).then_some(item.position)
            },
            ..Default::default()
        }
    }

    /// Opens a feed's `scene`.
    pub fn of_scene(
        source: &str,
        scene: &fp_sources::FeedScene,
        start_at: Option<f64>,
    ) -> OpenRequest {
        OpenRequest {
            location: scene.url.clone(),
            source_id: Some(source.to_string()),
            entry: Some(scene.to_entry()),
            title: None,
            start_at,
            ..Default::default()
        }
    }

    /// This request for title `title` of its disc image, `None` for the main
    /// one. What another title is called goes: opened as the main one, that
    /// would name the image.
    pub(crate) fn for_disc_title(mut self, title: Option<String>) -> OpenRequest {
        let names = (self.title.iter_mut()).chain(self.entry.as_mut().map(|e| &mut e.name));
        for name in names {
            if let Some((disc, _)) = fp_core::disc::split_name(name) {
                *name = disc.to_string();
            }
        }
        self.disc_title = title;
        self
    }

    /// What the library has it under when that is at `location`.
    pub(crate) fn library_location<'a>(&self, location: &'a str) -> Cow<'a, str> {
        fp_core::disc::location(location, self.disc_title.as_deref())
    }

    /// The source its video is opened through, each time.
    pub(crate) fn opened_through(&self) -> Option<String> {
        match self.cast {
            true => Some(crate::services::WEB.into()),
            false => self.source_id.clone(),
        }
    }

    /// A persistent resource can only be opened through its embedded owner.
    pub(crate) fn bound_source_id(&self) -> Result<Option<String>, OpenError> {
        if !fp_sources::is_source_location(&self.location) {
            return Ok(self.source_id.clone());
        }
        let owner = fp_sources::location_owner(&self.location).ok_or(OpenError::NoSource)?;
        if self.source_id.as_deref().is_some_and(|id| id != owner) {
            return Err(OpenError::NoSource);
        }
        Ok(Some(owner))
    }

    /// What to call the video while it opens: the entry's or the record's
    /// title, else its file name.
    pub fn shown_title(&self) -> String {
        self.entry
            .as_ref()
            .map(|e| e.name.clone())
            .or_else(|| self.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| title_from_name(&last_segment(&self.location)))
    }
}

pub(super) fn title_from_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(name);
    stem.replace(['_', '.'], " ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::source::EntryKind;

    #[test]
    fn the_main_title_is_not_called_what_another_was() {
        let name = "Film · 00801";
        let extra = OpenRequest {
            location: "/v/Film.iso".into(),
            disc_title: Some("00801".into()),
            title: Some(name.into()),
            entry: Some(Entry::new(name, "/v/Film.iso", EntryKind::Video)),
            ..Default::default()
        };
        let film = extra.for_disc_title(None);
        assert_eq!((film.disc_title, film.title), (None, Some("Film".into())));
        assert_eq!(film.entry.unwrap().name, "Film");
    }

    #[test]
    fn source_owned_requests_bind_the_owner_without_a_library_record() {
        let location = fp_sources::location::encode("server", "mb", "item=movie&version=edition");
        let mut request = OpenRequest {
            location,
            ..Default::default()
        };
        assert_eq!(
            request.bound_source_id().unwrap().as_deref(),
            Some("server")
        );
        request.source_id = Some("another-account".into());
        assert!(request.bound_source_id().is_err());
        request.source_id = None;
        request.location = "source://wrong/server/mb/item".into();
        assert!(request.bound_source_id().is_err());
        request.location = "http://public.example/movie.mp4".into();
        assert!(request.bound_source_id().unwrap().is_none());
    }

    #[test]
    fn titles_from_names() {
        assert_eq!(title_from_name("My.Video_2024.mkv"), "My Video 2024");
    }

    #[test]
    fn an_opening_video_shows_its_title_not_its_address() {
        let from_library = OpenRequest {
            location: "https://server/heresphere/4127".into(),
            title: Some("Beach Day".into()),
            ..Default::default()
        };
        assert_eq!(from_library.shown_title(), "Beach Day");
        let from_a_feed = OpenRequest {
            location: "https://server/deovr/4127".into(),
            entry: Some(Entry::new(
                "Beach Day",
                "https://server/deovr/4127",
                EntryKind::Video,
            )),
            ..Default::default()
        };
        assert_eq!(from_a_feed.shown_title(), "Beach Day");
        let by_address = OpenRequest {
            location: "https://nas/videos/Beach_Day.mp4?token=abc".into(),
            ..Default::default()
        };
        assert_eq!(by_address.shown_title(), "Beach Day");
    }
}
