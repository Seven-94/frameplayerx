//! Opening, switching, adding and deleting profiles. The main loop builds
//! the next app for the profile asked for ([`App::take_profile_change`]):
//! nothing of one profile's lives on in another's.

use super::placement::Room;
use super::*;
use crate::Error;
use crate::profiles::{self, Profile};
use crate::ui::{ProfileAction, QueueAction};
use ui::profiles::{PictureChoice, ProfileForm};

/// What the main loop is asked to open next.
pub enum ProfileChange {
    Open(Box<Profile>),
    /// "Who's watching?", with no profile open.
    Who,
}

/// What came while "Who's watching?" showed, for the profile opened next.
#[derive(Default)]
pub(super) struct Waiting {
    casts: Vec<fp_remote::CastEvent>,
    /// The video FramePlayerX was started with.
    open: Option<OpenRequest>,
}

/// What goes on from one app to the next: the headset's, not a profile's.
pub struct Handover {
    /// The phone remote, script players' API and casting, with why they
    /// couldn't start.
    pub(super) remote: (Option<fp_remote::RemoteHub>, Option<String>),
    evdev: Option<crate::input::evdev::EvdevReader>,
    about: Vec<(String, String)>,
    /// With the question about a new device that wasn't answered.
    waiting: Waiting,
    /// The video last cast: the remote goes on asking how it is.
    cast_id: u64,
    updates: Updates,
    /// Where the panels and the surroundings are in the room: they stay
    /// there, rather than coming to where the head points to switch.
    room: Room,
}

/// The open profile's app with its `library`, going on from `handover` when
/// another came before it.
pub fn make_app(
    settings: Settings,
    library: fp_library::Result<Library>,
    handover: Option<Handover>,
) -> Result<App, Error> {
    match library {
        Ok(library) => Ok(match handover {
            Some(h) => App::handed(settings, library, h),
            None => App::new(settings, library),
        }),
        Err(e @ fp_library::Error::TooNew { .. }) => {
            log::warn!("{e}");
            Ok(App::outdated(settings, handover)?)
        }
        Err(e) => Err(e.into()),
    }
}

/// The first app: "Who's watching?" once there are two profiles or more, or
/// the only one has a PIN, else that one's.
pub fn first_app(settings: Settings) -> Result<App, Error> {
    let profiles = profiles::list();
    if profiles.len() > 1 || profiles.iter().any(|p| p.pin.is_some()) {
        return Ok(App::who_is_watching(settings, None)?);
    }
    let returning = Library::exists_in(&fp_core::dirs::own_data_dir());
    let mut app = make_app(settings, Library::open_default(), None)?;
    app.offer_whats_new(returning);
    Ok(app)
}

/// The app for `change`, after `app`, which shuts down: what is the
/// headset's goes on, nothing of the profile that was open.
pub fn next_app(
    mut app: App,
    renderer: &mut Renderer,
    change: ProfileChange,
) -> Result<App, Error> {
    renderer.wait_idle();
    app.release_panels(renderer);
    let handover = Some(app.hand_over());
    app.leave();
    let who = |handover| {
        fp_core::dirs::set_profile(None);
        App::who_is_watching(Settings::load(&Settings::headset_path()), handover)
    };
    Ok(match change {
        ProfileChange::Who => {
            log::info!("who's watching");
            who(handover)?
        }
        ProfileChange::Open(p) => {
            profiles::open(&p);
            log::info!("opening a profile");
            let returning = Library::exists_in(&fp_core::dirs::own_data_dir());
            match Library::open_default() {
                // The others may still open.
                Err(e) if !matches!(e, fp_library::Error::TooNew { .. }) => {
                    log::error!("the profile's library: {e}");
                    let mut app = who(handover)?;
                    app.profile_unopened(&p, &e);
                    app
                }
                library => {
                    let mut app = make_app(Settings::load_open(), library, handover)?;
                    app.offer_whats_new(returning);
                    app
                }
            }
        }
    })
}

impl App {
    pub(super) fn profile_action(&mut self, a: ProfileAction) {
        match a {
            ProfileAction::Open { index, pin } => self.open_profile(index, pin),
            ProfileAction::Switch => self.switch_profile(),
            ProfileAction::Save(f) => self.save_profile(*f),
            ProfileAction::Delete { id, pin } => self.delete_profile(&id, &pin),
            ProfileAction::AccountPictures => self.account_pictures(),
        }
    }

    /// "Who's watching?" alone: no profile is open, and no source or
    /// library either. `handover` is from the app before, if any.
    pub fn who_is_watching(
        settings: Settings,
        handover: Option<Handover>,
    ) -> fp_library::Result<App> {
        Ok(App::build(
            settings,
            Library::open_in_memory()?,
            Mode::Who,
            handover,
        ))
    }

    pub fn take_profile_change(&mut self) -> Option<ProfileChange> {
        self.profile_change.take()
    }

    /// Takes what the next app goes on with, before this one shuts down.
    pub fn hand_over(&mut self) -> Handover {
        let mut waiting = std::mem::take(&mut self.waiting);
        if let Some(ask) = self.ui.bar.cast_ask.take()
            && let Ok(address) = ask.address.parse()
        {
            waiting.casts.push(fp_remote::CastEvent::Ask {
                media: ask.media,
                address,
            });
        }
        Handover {
            remote: (
                self.services.remote.take(),
                self.services.remote_error.take(),
            ),
            evdev: self.km.reader.take(),
            about: std::mem::take(&mut self.ui.settings_page.about),
            waiting,
            cast_id: self.cast.id,
            updates: std::mem::take(&mut self.updates),
            room: self.placement.room,
        }
    }

    /// Goes on with what the app before it handed over, but the remote,
    /// which [`Services::new`] took.
    pub(super) fn take_over(&mut self, h: Handover) {
        self.placement.stay_in(h.room);
        if let Some(e) = h.evdev {
            self.ui.km.status = e.status();
            self.km.reader = Some(e);
        }
        self.ui.settings_page.about = h.about;
        self.updates = h.updates;
        self.cast.id = h.cast_id;
        if let Some(req) = h.waiting.open {
            self.open(req);
        }
        for c in h.waiting.casts {
            self.cast_event(c);
        }
    }

    /// Frees what this app's panels hold in `renderer`.
    pub fn release_panels(&mut self, renderer: &mut Renderer) {
        let panels = self.panels.every().chain([&mut self.subs.panel]);
        for p in panels {
            if let Some(id) = p.id.take() {
                renderer.destroy_panel(id);
            }
        }
        self.release_seek_preview(renderer);
    }

    pub(super) fn open_profile(&mut self, index: usize, pin: String) {
        let Some(p) = self.ui.profiles.all.get(index).cloned() else {
            return;
        };
        if let Some(hash) = &p.pin
            && !crate::pin::verify(hash, &pin)
        {
            if let Some(w) = self.ui.profiles.who.as_mut() {
                w.wrong = true;
                w.pin.clear();
            }
            self.panels[MAIN].request_repaint();
            return;
        }
        self.profile_change = Some(ProfileChange::Open(Box::new(p)));
    }

    /// "Who's watching?" again, as profile `p`'s library doesn't open.
    pub fn profile_unopened(&mut self, p: &Profile, error: &fp_library::Error) {
        self.ui.long_toast(tr!(
            "profiles-error-open",
            name = ui::profiles::name(p),
            error = crate::errors::library(error)
        ));
    }

    pub(super) fn switch_profile(&mut self) {
        if self.playback.is_none() {
            self.profile_change = Some(ProfileChange::Who);
        }
    }

    pub(super) fn save_profile(&mut self, f: ProfileForm) {
        let result = match f.profile(&self.ui.profiles.all).cloned() {
            Some(p) => self.change_profile(p, &f),
            None => self.add_profile(&f),
        };
        match result {
            Ok(toast) => self.ui.toast(toast),
            Err(e) => {
                log::warn!("saving a profile: {e}");
                self.ui.toast(tr!("profiles-error-save", error = e));
            }
        }
        self.ui.profiles.all = profiles::list();
        self.ui.profiles.open = profiles::current();
        self.panels[MAIN].request_repaint();
    }

    fn change_profile(&mut self, mut p: Profile, f: &ProfileForm) -> Result<String, String> {
        // Settings › Profiles doesn't offer it.
        if !profiles::may_change(&self.ui.profiles.open, &p) {
            return Err("the first profile is changed only from itself".into());
        }
        if profiles::asks_pin(&self.ui.profiles.open, &p)
            && !p
                .pin
                .as_deref()
                .is_some_and(|h| crate::pin::verify(h, &f.unlock))
        {
            return Err(tr!("pin-wrong").to_string());
        }
        p.name = f.name.trim().chars().take(profiles::NAME_MAX).collect();
        p.colour = f.colour % profiles::COLOURS;
        if f.remove_pin {
            p.pin = None;
        } else if !f.pin.is_empty() {
            p.pin = Some(crate::pin::hash(&f.pin));
        }
        match &f.picture {
            PictureChoice::Keep => {}
            PictureChoice::Initial => p.set_icon(None),
            PictureChoice::Icon(i) => p.set_icon(Some(i)),
            PictureChoice::Server(source) => {
                let fetched = self
                    .ui
                    .profiles
                    .account_pictures
                    .iter()
                    .find(|a| &a.source == source);
                match fetched.and_then(|a| std::fs::read(&a.path).ok()) {
                    Some(image) => {
                        p.set_picture(&image, source).map_err(|e| e.to_string())?;
                    }
                    None => self.fetch_picture(&p, source),
                }
            }
        }
        p.save().map_err(|e| e.to_string())?;
        Ok(tr!("profiles-saved", name = p.name.as_str()))
    }

    /// Makes source `source`'s account picture profile `p`'s, once it
    /// comes.
    fn fetch_picture(&mut self, p: &Profile, source: &str) {
        let Some(src) = self.services.opener.source(source) else {
            return;
        };
        let (profile, source) = (p.id.clone(), source.to_string());
        self.jobs.spawn("profile-picture", move || {
            let name = src.name().to_string();
            let result = src.account_picture().map_err(|e| crate::errors::source(&e));
            Job::ProfilePicture {
                profile,
                source,
                name,
                result,
            }
        });
    }

    /// Fetches the pictures of the open profile's media server accounts, to
    /// choose from, into a folder of their own.
    pub(super) fn account_pictures(&mut self) {
        self.ui.profiles.account_pictures.clear();
        let folder = fp_core::dirs::own_cache_dir().join("account-pictures");
        let _ = std::fs::remove_dir_all(&folder);
        for c in self
            .services
            .source_configs
            .iter()
            .filter(|c| profiles::has_account_picture(c))
        {
            let Some(src) = self.services.opener.source(c.id()) else {
                continue;
            };
            let folder = folder.join(c.id().replace(|ch: char| !ch.is_ascii_alphanumeric(), "_"));
            self.jobs.spawn("account-picture", move || {
                let picture = src
                    .account_picture()
                    .inspect_err(|e| log::info!("no account picture from {}: {e}", src.name()))
                    .ok()
                    .flatten()
                    .and_then(|image| profiles::write_picture(&folder, &image).ok().flatten())
                    .map(|file| ui::profiles::AccountPicture {
                        source: src.id().to_string(),
                        name: src.name().to_string(),
                        path: folder.join(file),
                    });
                Job::AccountPicture(picture)
            });
        }
    }

    pub(super) fn account_picture(&mut self, picture: Option<ui::profiles::AccountPicture>) {
        if let Some(p) = picture
            && self.ui.profiles.form.is_some()
        {
            self.ui.profiles.account_pictures.push(p);
            self.panels[MAIN].request_repaint();
        }
    }

    pub(super) fn profile_picture(
        &mut self,
        profile: Option<String>,
        source: &str,
        name: &str,
        result: Result<Option<Vec<u8>>, String>,
    ) {
        let Some(mut p) = profiles::list().into_iter().find(|p| p.id == profile) else {
            return;
        };
        let told = match result {
            Ok(Some(image)) => match p.set_picture(&image, source).and_then(|set| {
                p.save()?;
                Ok(set)
            }) {
                Ok(true) => None,
                Ok(false) => Some(tr!("profiles-picture-none", name = name)),
                Err(e) => Some(tr!(
                    "profiles-picture-failed",
                    name = name,
                    error = e.to_string()
                )),
            },
            Ok(None) => Some(tr!("profiles-picture-none", name = name)),
            Err(e) => Some(tr!("profiles-picture-failed", name = name, error = e)),
        };
        if let Some(t) = told {
            self.ui.toast(t);
        }
        self.ui.profiles.all = profiles::list();
        self.ui.profiles.open = profiles::current();
        self.panels[MAIN].request_repaint();
    }

    fn add_profile(&mut self, f: &ProfileForm) -> Result<String, String> {
        let first = self.ui.profiles.all.first().cloned().unwrap_or_default();
        if first.name.is_empty() && !f.first_name.trim().is_empty() {
            let mut named = first;
            named.name = f
                .first_name
                .trim()
                .chars()
                .take(profiles::NAME_MAX)
                .collect();
            named.save().map_err(|e| e.to_string())?;
        }
        let mut p = profiles::create(&f.name, f.colour).map_err(|e| e.to_string())?;
        if !f.pin.is_empty() {
            p.pin = Some(crate::pin::hash(&f.pin));
        }
        if let PictureChoice::Icon(i) = &f.picture {
            p.icon = Some(i.clone());
        }
        p.save().map_err(|e| e.to_string())?;
        let sources: Vec<_> = self
            .services
            .source_configs
            .iter()
            .filter(|c| f.copy.contains(c.id()) && profiles::copyable(c))
            .map(profiles::copy_for_another)
            .collect();
        profiles::start(&p, &sources, &self.settings).map_err(|e| crate::errors::source(&e))?;
        log::info!("profile added, with {} sources", sources.len());
        Ok(tr!("profiles-added", name = p.name.as_str()))
    }

    pub(super) fn delete_profile(&mut self, id: &str, pin: &str) {
        let Some(p) = self
            .ui
            .profiles
            .all
            .iter()
            .find(|p| p.id.as_deref() == Some(id))
            .filter(|p| p.id != self.ui.profiles.open.id)
            .cloned()
        else {
            return;
        };
        self.panels[MAIN].request_repaint();
        if profiles::asks_pin(&self.ui.profiles.open, &p)
            && !p.pin.as_deref().is_some_and(|h| crate::pin::verify(h, pin))
        {
            if let Some(f) = self.ui.profiles.form.as_mut() {
                f.wrong = true;
                f.unlock.clear();
            }
            return;
        }
        self.ui.profiles.form = None;
        match profiles::delete(id) {
            Ok(()) => {
                log::info!("profile deleted");
                self.ui
                    .toast(tr!("profiles-deleted", name = p.name.as_str()));
                self.jobs.spawn("profile-delete", || {
                    profiles::clear_deleted();
                    Job::Done
                });
            }
            Err(e) => {
                log::warn!("deleting a profile: {e}");
                self.ui
                    .toast(tr!("profiles-error-delete", error = e.to_string()));
            }
        }
        self.ui.profiles.all = profiles::list();
    }

    /// Opens a location (path or URL) as if picked in the UI, once a profile
    /// is open.
    pub fn open(&mut self, req: OpenRequest) {
        if self.ui.profiles.who.is_some() {
            self.waiting.open = Some(req);
        } else {
            self.apply(QueueAction::Play(req));
        }
    }

    /// A cast that comes while nobody's profile is open waits for one.
    pub(super) fn hold_cast(
        &mut self,
        event: fp_remote::CastEvent,
    ) -> Option<fp_remote::CastEvent> {
        if self.ui.profiles.who.is_none() {
            return Some(event);
        }
        self.waiting.casts.push(event);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PIN and another one.
    fn pins() -> (String, String) {
        let n = std::process::id() % 10_000;
        (format!("{n:04}"), format!("{:04}", (n + 1) % 10_000))
    }

    #[test]
    fn a_profile_with_a_pin_opens_only_with_it() {
        let mut app = App::new(Settings::default(), Library::open_in_memory().unwrap());
        let (pin, wrong) = pins();
        let mut bea = Profile::default();
        bea.id = Some("a1b2c3d4".into());
        bea.pin = Some(crate::pin::hash(&pin));
        app.ui.profiles.all = vec![Profile::default(), bea];
        app.ui.profiles.who = Some(Default::default());
        app.apply(ProfileAction::Open {
            index: 1,
            pin: wrong,
        });
        assert!(app.take_profile_change().is_none());
        assert!(app.ui.profiles.who.as_ref().is_some_and(|w| w.wrong));
        app.apply(ProfileAction::Open { index: 1, pin });
        assert!(matches!(
            app.take_profile_change(),
            Some(ProfileChange::Open(p)) if p.id.as_deref() == Some("a1b2c3d4")
        ));
        app.apply(ProfileAction::Open {
            index: 0,
            pin: String::new(),
        });
        assert!(matches!(
            app.take_profile_change(),
            Some(ProfileChange::Open(p)) if p.is_first()
        ));
        app.apply(ProfileAction::Switch);
        assert!(matches!(
            app.take_profile_change(),
            Some(ProfileChange::Who)
        ));
    }

    #[test]
    fn deleting_someone_s_profile_takes_their_pin() {
        let mut app = App::new(Settings::default(), Library::open_in_memory().unwrap());
        let (pin, wrong) = pins();
        let mut kai = Profile::default();
        kai.id = Some("0a0b0c0d".into());
        let mut bea = Profile::default();
        bea.id = Some("a1b2c3d4".into());
        bea.pin = Some(crate::pin::hash(&pin));
        app.ui.profiles.open = kai.clone();
        app.ui.profiles.all = vec![Profile::default(), bea, kai];
        app.ui.profiles.form = Some(ProfileForm {
            deleting: true,
            unlock: wrong.clone(),
            ..ProfileForm::default()
        });
        app.apply(ProfileAction::Delete {
            id: "a1b2c3d4".into(),
            pin: wrong,
        });
        let form = app.ui.profiles.form.as_ref().expect("asked again");
        assert!(form.wrong && form.unlock.is_empty());
        assert_eq!(app.ui.profiles.all.len(), 3);
        assert!(app.ui.current_toast().is_none());
    }

    #[test]
    fn changing_someone_s_profile_takes_their_pin() {
        let mut app = App::new(Settings::default(), Library::open_in_memory().unwrap());
        let (pin, wrong) = pins();
        let mut kai = Profile::default();
        kai.id = Some("0a0b0c0d".into());
        let mut bea = Profile::default();
        bea.id = Some("a1b2c3d4".into());
        bea.pin = Some(crate::pin::hash(&pin));
        app.ui.profiles.open = kai.clone();
        app.ui.profiles.all = vec![Profile::default(), bea, kai];
        app.apply(ProfileAction::Save(Box::new(ProfileForm {
            editing: Some(Some("a1b2c3d4".into())),
            name: "Bea".into(),
            remove_pin: true,
            unlock: wrong,
            unlocked: true,
            ..ProfileForm::default()
        })));
        let toast = app.ui.current_toast().unwrap_or_default();
        assert!(toast.contains(tr!("pin-wrong")), "{toast}");
    }

    #[test]
    fn what_the_headset_was_at_goes_on_after_a_switch() {
        let mut app = App::new(Settings::default(), Library::open_in_memory().unwrap());
        app.updates.status = ui::UpdateStatus::Installed {
            version: "9.9.9".into(),
        };
        app.cast.id = 7;
        let mut who = App::who_is_watching(Settings::default(), Some(app.hand_over())).unwrap();
        who.open(OpenRequest {
            location: "/films/a.mp4".into(),
            ..Default::default()
        });
        assert!(who.ui.opening.title.is_none(), "nobody is watching yet");
        assert_eq!(who.cast.id, 7);
        let handover = who.hand_over();
        assert!(handover.waiting.open.is_some());
        let next = App::handed(
            Settings::default(),
            Library::open_in_memory().unwrap(),
            handover,
        );
        assert!(
            next.ui.opening.title.is_some(),
            "it opens for whoever was picked"
        );
        assert_eq!(next.cast.id, 7);
        assert!(matches!(
            next.updates.status,
            ui::UpdateStatus::Installed { .. }
        ));
    }

    #[test]
    fn the_panels_stay_where_they_were_on_a_switch() {
        let mut app = App::new(Settings::default(), Library::open_in_memory().unwrap());
        let placed = Mat4::from_translation(Vec3::new(0.5, 1.6, -0.2));
        app.placement.stay_in(Room {
            anchor: Some(placed),
            surroundings: Some((Vec3::new(0.5, 1.6, -0.2), Quat::IDENTITY)),
        });
        let next = App::who_is_watching(Settings::default(), Some(app.hand_over())).unwrap();
        assert_eq!(next.placement.room.anchor, Some(placed));
        assert!(
            !next.placement.recenter,
            "not placed again where the head points"
        );
    }
}
