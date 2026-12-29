//! The titles of a Blu-ray disc image as the library has them. The image's
//! own location is its main title; any other is a video of its own, at that
//! location followed by the title.

use std::borrow::Cow;

const TITLE: &str = "#title=";
const NAMED: &str = " · ";

/// Where the library has title `title` of the disc image at `image`; `None`
/// is its main one, or a video that isn't a disc.
pub fn location<'a>(image: &'a str, title: Option<&str>) -> Cow<'a, str> {
    match title {
        Some(title) => format!("{image}{TITLE}{title}").into(),
        None => image.into(),
    }
}

/// The file at a [`location`], and the title.
pub fn split(location: &str) -> (&str, Option<&str>) {
    match location.rsplit_once(TITLE) {
        Some((image, title))
            if !title.is_empty() && title.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            (image, Some(title))
        }
        _ => (location, None),
    }
}

/// The locations of every title of the image at `image` but its main one:
/// from the first up to, not including, the second.
pub fn titles(image: &str) -> (String, String) {
    let first = format!("{image}{TITLE}");
    // The character after the last of the mark.
    let end = format!("{image}{}>", TITLE.trim_end_matches('='));
    (first, end)
}

/// What title `title` of the disc called `disc` is called. Discs don't name
/// their titles.
pub fn name(disc: &str, title: &str) -> String {
    format!("{disc}{NAMED}{title}")
}

/// The disc's name and the title in a [`name`].
pub fn split_name(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once(NAMED)
        .filter(|(_, title)| title.len() == 5 && title.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_at_its_image() {
        for image in ["/v/A #1.iso", "source://source/nas/smb/Films%2FA.iso"] {
            let title = location(image, Some("00801"));
            assert_eq!(split(&title), (image, Some("00801")));
            assert_eq!(location(image, None), image);
            assert_eq!(split(image), (image, None));
            let (first, end) = titles(image);
            assert!(*first < *title && *title < *end);
            assert!(*image < *first);
        }
        for file in ["/v/a#title=1.mkv", "/v/a#title=", "/v/#titles.mkv"] {
            assert_eq!(split(file), (file, None), "{file}");
        }
    }

    #[test]
    fn a_title_is_named_after_its_disc() {
        let title = name("A · B", "00801");
        assert_eq!(title, "A · B · 00801");
        assert_eq!(split_name(&title), Some(("A · B", "00801")));
        for other in ["A", "A · B", "A · 2049"] {
            assert_eq!(split_name(other), None, "{other}");
        }
    }
}
