//! Which audio track a video starts with.

use fp_core::language::Tag;
use fp_media::MediaInfo;

/// Parts of the words that name a commentary or an audio description in a
/// track's title. Many files, and Jellyfin and Emby, say so nowhere else.
const ASIDES: &[&str] = &[
    "comment",
    "coment",
    "komment",
    "koment",
    "descri",
    "deskri",
    "deskry",
    "コメンタリー",
    "音声ガイド",
    "评论",
    "評論",
];

struct Track<'a> {
    language: Option<&'a str>,
    title: Option<&'a str>,
    /// Marked as a commentary, an audio description or the like.
    aside: bool,
    /// What plays when no language is set.
    own: bool,
    default: bool,
}

/// The place in `tracks` of the one to start with in `language`: the one
/// that plays anyway when it is in it, else one marked default, else the
/// first. None when only a commentary or an audio description is in it.
fn choose<'a>(language: &str, tracks: impl Iterator<Item = Track<'a>>) -> Option<usize> {
    let titled_aside = |title: &str| {
        let title = title.to_lowercase();
        ASIDES.iter().any(|word| title.contains(word))
    };
    tracks
        .enumerate()
        .filter(|(_, t)| {
            Tag::parse(t.language.unwrap_or("")).code == Some(language)
                && !t.aside
                && !t.title.is_some_and(titled_aside)
        })
        .min_by_key(|(_, t)| (!t.own, !t.default))
        .map(|(at, _)| at)
}

/// The stream a file starts with: the one picked for it while it is still
/// there, else the one in `language`. None leaves it to the file.
pub fn starting(picked: Option<usize>, language: Option<&str>, info: &MediaInfo) -> Option<usize> {
    let streams: Vec<_> = info.audio_streams().collect();
    picked
        .filter(|i| streams.iter().any(|s| s.index == *i))
        .or_else(|| {
            let tracks = streams.iter().map(|s| Track {
                language: s.language.as_deref(),
                title: s.title.as_deref(),
                aside: s.aside,
                own: Some(s.index) == info.audio,
                default: s.default,
            });
            choose(language?, tracks).map(|at| streams[at].index)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track<'a>(language: &'a str, title: &'a str) -> Track<'a> {
        Track {
            language: Some(language).filter(|l| !l.is_empty()),
            title: Some(title).filter(|t| !t.is_empty()),
            aside: false,
            own: false,
            default: false,
        }
    }

    #[test]
    fn a_language_picks_its_first_or_default_track() {
        let film = || {
            vec![
                Track {
                    own: true,
                    default: true,
                    ..track("eng", "")
                },
                track("jpn", "Stereo"),
                track("ger", "DTS 5.1"),
                track("deu", "Stereo"),
            ]
        };
        let starts = |language, tracks: Vec<Track>| choose(language, tracks.into_iter());
        assert_eq!(starts("en", film()), Some(0));
        assert_eq!(starts("ja", film()), Some(1));
        assert_eq!(starts("de", film()), Some(2), "either code for German");
        assert_eq!(starts("fr", film()), None, "left to the file");

        let mut defaults = film();
        defaults[3].default = true;
        assert_eq!(starts("de", defaults), Some(3));
        // What plays anyway stays when it is in the language.
        let mut second = film();
        second[0].own = false;
        second[2].default = true;
        second[3].own = true;
        assert_eq!(starts("de", second), Some(3));
        assert_eq!(starts("en", vec![track("", ""), track("und", "")]), None);
    }

    #[test]
    fn commentary_and_audio_description_are_skipped() {
        for title in [
            "Director's Commentary",
            "Audio Description (Stereo)",
            "English Descriptive",
            "Kommentar des Regisseurs",
            "Audiodeskription",
            "Commentaires du réalisateur",
            "Comentario del director",
            "Komentarz reżysera",
            "オーディオコメンタリー",
        ] {
            let tracks = [track("en", title), track("en", "Surround 5.1")];
            assert_eq!(choose("en", tracks.into_iter()), Some(1), "{title}");
            assert_eq!(choose("en", [track("en", title)].into_iter()), None);
        }
        let marked = Track {
            aside: true,
            own: true,
            default: true,
            ..track("en", "")
        };
        let tracks = [marked, track("en", "")];
        assert_eq!(choose("en", tracks.into_iter()), Some(1));
    }
}
