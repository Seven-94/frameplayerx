//! What is said while a video opens, and when it didn't.

#[derive(Default)]
pub struct Opening {
    /// The video that is opening.
    pub title: Option<String>,
    /// It is a cast video, which the app that casts it is slow to send.
    pub cast_waits: bool,
    /// Why the last one didn't open.
    pub error: Option<String>,
}

impl Opening {
    /// What is said while the video `title` opens.
    pub fn text(&self, title: &str) -> String {
        if self.cast_waits {
            tr!("cast-waiting", title = title)
        } else {
            tr!("library-opening", title = title)
        }
    }
}
