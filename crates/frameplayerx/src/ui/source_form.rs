//! The form that adds a source, or changes one.

use super::add_on_form::{self, AddOnForm};
use super::confirm::Confirm;
use super::fields::{name_field, text_field};
use super::keyboard::latin_field;
use super::path_picker::{PathPicker, Pick};
use super::source_pin::pin_rows;
use super::sources::{kind_icon, kind_label};
use super::theme::{self, Weight};
use super::widgets::{self, Kind, Tip};
use super::{Actions, SourceAction, View, icons, plex};
use egui::{Align, Layout, RichText, Vec2};
use fp_sources::{Credentials, SourceConfig, SourceKind, urlutil};

/// Add-source form, also for editing one.
pub struct SourceForm {
    /// The source being edited (its id and what the form doesn't show are
    /// kept); `None` when adding.
    pub editing: Option<SourceConfig>,
    /// Which type of source to add is still being chosen.
    pub choosing: bool,
    pub kind: SourceKind,
    pub name: String,
    pub address: String,
    pub username: String,
    pub password: String,
    /// An SFTP source's private key file and its passphrase.
    pub key_file: String,
    pub key_passphrase: String,
    /// Key files found on the headset, offered for an SFTP source; looked
    /// for once, when the form first shows them.
    pub key_files: Option<Vec<String>>,
    /// Whether the key file is password-protected, with the path it was
    /// checked at; checked again when the path changes.
    pub key_locked: Option<(String, Option<bool>)>,
    pub insecure_tls: bool,
    pub parallel_downloads: bool,
    /// A media server's page has a Folders library.
    pub folders_library: bool,
    /// A share is scanned and shown as a library.
    pub library: bool,
    /// The user and group IDs an NFS source sends; blank for this device's.
    pub nfs_uid: String,
    pub nfs_gid: String,
    pub limit_play_all: bool,
    pub play_all_limit: String,
    /// Signing in to a Jellyfin/Emby server with Quick Connect rather than a
    /// password.
    pub use_quick_connect: bool,
    pub quick_connect: QuickConnect,
    pub plex: plex::Connect,
    pub add_on: AddOnForm,
    pub removing: Confirm,
    /// Choosing the folder or key file, in place of the form.
    pub picker: Option<PathPicker>,
}

impl SourceForm {
    /// To add a source: its type first, then the form for that.
    pub fn adding() -> SourceForm {
        SourceForm {
            choosing: true,
            ..SourceForm::default()
        }
    }

    /// Goes on to the form for a source of type `kind`.
    pub(super) fn fill_in(&mut self, kind: SourceKind) {
        self.kind = kind;
        self.choosing = false;
    }

    /// One step back: to choosing another type, or out (`None`).
    pub(super) fn back(mut self) -> Option<SourceForm> {
        if self.choosing || self.editing.is_some() {
            return None;
        }
        self.choosing = true;
        // An add-on still being asked would be saved once it answers.
        self.add_on.check = add_on_form::Check::Idle;
        Some(self)
    }

    pub(super) fn title(&self) -> String {
        match &self.editing {
            Some(c) => tr!("source-edit-title", name = c.name()),
            None if self.choosing => tr!("sources-add-a-source").to_string(),
            None => tr!("source-add-title", name = self.kind_name()),
        }
    }

    /// The type of source; for an add-on, what that is called.
    fn kind_name(&self) -> &str {
        let add_on = match self.kind {
            SourceKind::AddOn => self.add_on.name(),
            _ => None,
        };
        add_on.unwrap_or(kind_label(self.kind))
    }

    /// What stands beside the title: the type of a source being edited, and
    /// who made an add-on and which version of it this is.
    fn about(&self) -> String {
        let mut about = Vec::new();
        if self.editing.is_some() {
            about.push(self.kind_name());
        }
        if self.kind == SourceKind::AddOn {
            about.extend(self.add_on.made());
        }
        about.join("  ·  ")
    }
}

/// Signing in to a Jellyfin/Emby server with Quick Connect.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum QuickConnect {
    #[default]
    Idle,
    /// Asking the server for a pairing code.
    Requesting,
    /// Showing `code` until it is approved in another app; the server is
    /// asked with `secret` every few seconds.
    Waiting {
        code: String,
        secret: String,
        polled: std::time::Instant,
    },
    Authorized {
        token: String,
        user_id: Option<String>,
    },
    Failed(String),
}

impl Default for SourceForm {
    fn default() -> Self {
        SourceForm {
            editing: None,
            choosing: false,
            kind: SourceKind::MediaBrowser,
            name: String::new(),
            address: String::new(),
            username: String::new(),
            password: String::new(),
            key_file: String::new(),
            key_passphrase: String::new(),
            key_files: None,
            key_locked: None,
            insecure_tls: false,
            parallel_downloads: true,
            folders_library: false,
            library: false,
            nfs_uid: String::new(),
            nfs_gid: String::new(),
            limit_play_all: true,
            play_all_limit: crate::settings::DEFAULT_PLAY_ALL_LIMIT.to_string(),
            use_quick_connect: true,
            quick_connect: QuickConnect::Idle,
            plex: plex::Connect::default(),
            add_on: AddOnForm::default(),
            removing: Confirm::default(),
            picker: None,
        }
    }
}

/// Opens the form editing source `id`.
pub(super) fn edit(v: &mut View, id: &str) {
    if let Some(cfg) = v.services.source_config(id) {
        let mut form = edit_form(cfg);
        let limit = v.settings.play_all_limit(id);
        form.limit_play_all = limit.is_some();
        if let Some(limit) = limit {
            form.play_all_limit = limit.to_string();
        }
        v.state.sources.form = Some(form);
    }
}

/// The types of source to add in the groups they are offered in, with what
/// each is for. The add-ons come after them.
fn kinds() -> [(&'static str, Vec<(SourceKind, &'static str)>); 2] {
    [
        (
            tr!("local-folders"),
            vec![
                (SourceKind::Library, tr!("source-kind-library-desc")),
                (SourceKind::Smb, tr!("source-kind-smb-desc")),
                (SourceKind::Nfs, tr!("source-kind-nfs-desc")),
                (SourceKind::Sftp, tr!("source-kind-sftp-desc")),
                (SourceKind::WebDav, tr!("source-kind-webdav-desc")),
                (SourceKind::Http, tr!("source-kind-http-desc")),
            ],
        ),
        (
            tr!("source-group-servers"),
            vec![
                (SourceKind::MediaBrowser, tr!("source-kind-jellyfin-desc")),
                (SourceKind::Plex, tr!("source-kind-plex-desc")),
                (SourceKind::Dlna, tr!("source-kind-dlna-desc")),
                (SourceKind::DeoVr, tr!("source-kind-deovr-desc")),
                (SourceKind::HereSphere, tr!("source-kind-heresphere-desc")),
            ],
        ),
    ]
}

/// Compact names for the tiles; the form's title has the full label.
fn kind_tile_label(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::DeoVr => "DeoVR",
        SourceKind::HereSphere => "HereSphere",
        SourceKind::Smb => "SMB",
        SourceKind::Sftp => "SFTP",
        SourceKind::Nfs => "NFS",
        _ => kind_label(kind),
    }
}

pub(super) fn address_hint(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Local | SourceKind::Library if cfg!(windows) => r"D:\Movies",
        SourceKind::Local | SourceKind::Library if fp_core::on_a_pc() => "/home/you/Videos/Movies",
        SourceKind::Local | SourceKind::Library => "/home/steamos/Videos/Movies",
        SourceKind::MediaBrowser => "http://192.168.1.10:8096",
        SourceKind::Plex => "http://192.168.1.10:32400",
        SourceKind::DeoVr => "http://192.168.1.10:9999/deovr",
        SourceKind::HereSphere => "http://192.168.1.10:9999/heresphere",
        SourceKind::WebDav => "https://nas.local/dav/videos/",
        SourceKind::Http => "http://192.168.1.10:8080/videos/",
        SourceKind::Smb => "smb://nas.local/videos",
        SourceKind::Sftp => "sftp://pc.local/~/Videos",
        SourceKind::Nfs => "nfs://nas.local/volume1/videos",
        SourceKind::Dlna | SourceKind::AddOn => "",
    }
}

pub(super) fn name_hint(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::MediaBrowser => tr!("source-name-hint-jellyfin"),
        SourceKind::Plex => "Plex",
        SourceKind::DeoVr => tr!("source-name-hint-deovr"),
        SourceKind::HereSphere => tr!("source-name-hint-heresphere"),
        SourceKind::WebDav => tr!("source-name-hint-webdav"),
        SourceKind::Http => tr!("source-name-hint-http"),
        SourceKind::Smb | SourceKind::Nfs => tr!("source-name-hint-smb"),
        SourceKind::Sftp => tr!("source-name-hint-sftp"),
        SourceKind::Local | SourceKind::Library => tr!("source-name-hint-library"),
        SourceKind::Dlna | SourceKind::AddOn => tr!("source-name-hint"),
    }
}

/// Choosing which type of source to add.
pub(super) fn types_page(ui: &mut egui::Ui, v: &mut View) {
    let Some(f) = v.state.sources.form.as_mut() else {
        return;
    };
    let (back, _) = form_header(ui, f);
    for (group, kinds) in kinds() {
        let tiles: Vec<_> = kinds
            .iter()
            .map(|&(k, desc)| (kind_icon(k), kind_tile_label(k), desc))
            .collect();
        if let Some(i) = type_tiles(ui, group, &tiles) {
            f.fill_in(kinds[i].0);
        }
    }
    if fp_sources::addon::AVAILABLE {
        add_on_form::offered(ui, f, v.actions);
    }
    if back {
        v.state.sources.form = None;
    }
}

/// A group of types of source to pick from; the one pressed.
pub(super) fn type_tiles(
    ui: &mut egui::Ui,
    group: &str,
    tiles: &[(&str, &str, &str)],
) -> Option<usize> {
    widgets::section_label(ui, group);
    ui.add_space(4.0);
    let line = (theme::font(Weight::Regular, 15.0), theme::TEXT_2);
    let pressed = ui
        .push_id(group, |ui| widgets::icon_tiles(ui, 3, line, tiles))
        .inner;
    ui.add_space(12.0);
    pressed
}

pub(super) fn add_form(ui: &mut egui::Ui, v: &mut View) {
    let dlna_found = v.state.sources.dlna_found.clone();
    let searching = v.state.sources.dlna_searching;
    let pins = v.settings.source_pins.clone();
    let configs = v.services.source_configs.clone();
    let Some(f) = v.state.sources.form.as_mut() else {
        return;
    };
    let editing = f.editing.clone();
    if f.kind == SourceKind::AddOn {
        f.add_on.load();
    }
    let (back, remove) = form_header(ui, f);
    if remove && let Some(old) = &editing {
        v.actions.push(SourceAction::Remove(old.id().to_string()));
        v.state.sources.form = None;
        return;
    }
    let id = match &editing {
        Some(c) => c.id().to_string(),
        None => format!(
            "{}-{}",
            format!("{:?}", f.kind).to_lowercase(),
            fp_core::time::now_ms()
        ),
    };
    let save = if f.kind == SourceKind::Plex {
        plex::form(ui, f, id, v.actions)
    } else if f.kind == SourceKind::AddOn {
        add_on_form::form(ui, f, id, v.actions)
    } else if let Some(SourceConfig::Dlna(_)) = &editing {
        dlna_edit_form(ui, f, id)
    } else if f.kind == SourceKind::Dlna {
        dlna_search(ui, f, v.actions, &dlna_found, searching, &id)
    } else if f.kind == SourceKind::Library {
        library_form(ui, f, id, &configs, v.actions)
    } else {
        server_form(ui, f, id, editing.as_ref(), v.actions)
    };
    let save = save.zip(form_play_all_limit(f).ok());
    if let Some(old) = &editing {
        pin_rows(ui, v, old.id(), old.name(), pins.contains_key(old.id()));
    }
    if let Some((cfg, limit)) = save {
        v.actions.push(match editing {
            Some(_) => SourceAction::Update(cfg, limit),
            None => SourceAction::Add(cfg, limit),
        });
        v.state.sources.form = None;
    } else if back {
        let form = v.state.sources.form.take();
        v.state.sources.form = form.and_then(SourceForm::back);
    }
}

/// Remove source, which asks again: pressed once it turns red as
/// "Remove it?" for 4 seconds. Whether it was pressed again.
fn remove_button(ui: &mut egui::Ui, f: &mut SourceForm) -> bool {
    f.removing.button(
        ui,
        (),
        tr!("source-remove"),
        tr!("source-remove-confirm"),
        |ui, label, kind| {
            widgets::button_sized(ui, Some(icons::TRASH), label, kind, 44.0)
                .tip(tr!("sources-remove-all"))
        },
    )
}

/// The form's title, with what there is to say about it; whether the back
/// arrow was pressed, and whether Remove source was pressed again.
fn form_header(ui: &mut egui::Ui, f: &mut SourceForm) -> (bool, bool) {
    let mut back = false;
    let mut remove = false;
    let first = f.choosing || f.editing.is_some();
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        back = widgets::icon_button(ui, icons::ARROW_LEFT, 48.0, false)
            .tip(if first {
                tr!("common-cancel")
            } else {
                tr!("common-back")
            })
            .clicked();
        ui.label(
            RichText::new(f.title())
                .font(theme::font(Weight::Bold, 30.0))
                .color(theme::TEXT),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if f.editing.is_some() {
                remove = remove_button(ui, f);
            }
            if !f.choosing {
                let room = ui.available_width();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let font = theme::font(Weight::Regular, 16.0);
                    widgets::title_line(ui, &f.about(), font, theme::TEXT_2, room);
                });
            }
        });
    });
    ui.add_space(12.0);
    (back, remove)
}

fn supports_play_all_limit(kind: SourceKind) -> bool {
    kind.browsing() == fp_sources::Browsing::Folders && kind != SourceKind::AddOn
}

fn form_play_all_limit(form: &SourceForm) -> Result<Option<usize>, String> {
    if !supports_play_all_limit(form.kind) {
        return Ok(Some(crate::settings::DEFAULT_PLAY_ALL_LIMIT));
    }
    if !form.limit_play_all {
        return Ok(None);
    }
    form.play_all_limit
        .trim()
        .parse::<std::num::NonZeroUsize>()
        .map(|limit| Some(limit.get()))
        .map_err(|_| tr!("source-play-all-limit-invalid").into())
}

/// The switch for a media server's Folders library. Jellyfin can show one of
/// its own, which is then the only one.
pub(super) fn folders_library_row(r: &mut widgets::Rows, f: &mut SourceForm) {
    let desc = if f.kind == SourceKind::MediaBrowser {
        tr!("source-folders-library-jellyfin-desc")
    } else {
        tr!("source-folders-library-desc")
    };
    r.switch(
        tr!("source-folders-library"),
        Some(desc),
        &mut f.folders_library,
    );
}

/// The switch that makes a share a library too.
fn share_library_row(r: &mut widgets::Rows, f: &mut SourceForm) {
    r.switch(
        kind_label(SourceKind::Library),
        Some(tr!("source-share-library-desc")),
        &mut f.library,
    );
}

fn play_all_limit_row(rows: &mut widgets::Rows<'_>, form: &mut SourceForm) {
    rows.row(
        tr!("source-play-all-limit"),
        Some(tr!("source-play-all-limit-desc")),
        |ui| {
            widgets::switch(ui, &mut form.limit_play_all);
            if form.limit_play_all {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut form.play_all_limit)
                        .margin(egui::Margin::symmetric(12, 9))
                        .font(theme::font(Weight::Regular, 17.0))
                        .desired_width(104.0),
                );
                latin_field(&field);
            }
        },
    );
}

/// A library's name and folder, with folders worth having one for, and
/// when editing, its videos' upkeep.
fn library_form(
    ui: &mut egui::Ui,
    f: &mut SourceForm,
    id: String,
    configs: &[SourceConfig],
    actions: &mut Actions,
) -> Option<SourceConfig> {
    let mut save = None;
    widgets::rows(ui, |r| {
        r.row(
            tr!("source-name"),
            Some(tr!("source-name-desc-folder")),
            |ui| name_field(ui, &mut f.name, name_hint(f.kind)),
        );
        let offered = crate::services::libraries::suggestions(configs);
        folder_rows(r, f, &offered, actions);
        play_all_limit_row(r, f);
    });
    ui.add_space(12.0);
    let built = build_config(f, id).and_then(|cfg| match &cfg {
        SourceConfig::Library(l) => match crate::services::libraries::overlap(l, configs) {
            Some(other) => Err(tr!("source-library-overlap", other = other)),
            None => Ok(cfg),
        },
        _ => Ok(cfg),
    });
    ui.horizontal(|ui| match built {
        Ok(cfg) => {
            if widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary).clicked()
            {
                save = Some(cfg);
            }
        }
        Err(e) => {
            ui.add_enabled_ui(false, |ui| {
                widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary)
            });
            if !f.address.is_empty() {
                ui.label(RichText::new(e).color(theme::WARN));
            }
        }
    });
    if let Some(l) = &f.editing {
        videos_rows(ui, l.id(), actions);
    } else {
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr!("source-library-network"))
                .font(theme::font(Weight::Regular, 15.0))
                .color(theme::TEXT_3),
        );
    }
    save
}

/// The upkeep of library `id`'s videos.
fn videos_rows(ui: &mut egui::Ui, id: &str, actions: &mut Actions) {
    ui.add_space(20.0);
    widgets::section_label(ui, tr!("source-videos"));
    ui.add_space(4.0);
    widgets::rows(ui, |r| {
        r.row(
            tr!("source-rebuild-thumbnails"),
            Some(tr!("source-rebuild-thumbnails-desc")),
            |ui| {
                if widgets::button_sized(ui, None, tr!("source-rebuild"), Kind::Secondary, 44.0)
                    .clicked()
                {
                    actions.push(SourceAction::Rescan {
                        source: id.to_string(),
                        force: true,
                    });
                }
            },
        );
        r.row(tr!("source-retry-unreadable"), None, |ui| {
            if widgets::button_sized(ui, None, tr!("source-retry"), Kind::Secondary, 44.0).clicked()
            {
                actions.push(SourceAction::RetryFailed(id.to_string()));
            }
        });
    });
}

/// The name and description address of an existing discovered server.
fn dlna_edit_form(ui: &mut egui::Ui, f: &mut SourceForm, id: String) -> Option<SourceConfig> {
    let mut save = None;
    widgets::rows(ui, |r| {
        r.row(
            tr!("source-name"),
            Some(tr!("source-name-desc-server")),
            |ui| name_field(ui, &mut f.name, name_hint(f.kind)),
        );
        r.row(tr!("source-address"), None, |ui| {
            text_field(ui, &mut f.address, address_hint(f.kind), false);
        });
        parallel_downloads_row(r, f);
        play_all_limit_row(r, f);
    });
    ui.add_space(12.0);
    ui.horizontal(|ui| match build_config(f, id) {
        Ok(cfg) => {
            if widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary).clicked()
            {
                save = Some(cfg);
            }
        }
        Err(e) => {
            ui.add_enabled_ui(false, |ui| {
                widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary)
            });
            if !f.address.is_empty() {
                ui.label(RichText::new(e).color(theme::WARN));
            }
        }
    });
    save
}

/// Searching the network for DLNA servers, and adding one.
fn dlna_search(
    ui: &mut egui::Ui,
    f: &mut SourceForm,
    actions: &mut Actions,
    found: &[fp_sources::DlnaDevice],
    searching: bool,
    id: &str,
) -> Option<SourceConfig> {
    let mut save = None;
    ui.horizontal(|ui| {
        if ui
            .add_enabled_ui(!searching, |ui| {
                widgets::button(
                    ui,
                    Some(icons::MAGNIFYING_GLASS),
                    tr!("source-dlna-search"),
                    Kind::Primary,
                )
            })
            .inner
            .clicked()
        {
            actions.push(SourceAction::DiscoverDlna);
        }
        if searching {
            ui.spinner();
        }
    });
    ui.add_space(8.0);
    if found.is_empty() {
        if !searching {
            ui.label(RichText::new(tr!("source-dlna-none")).color(theme::TEXT_3));
        }
    } else {
        widgets::rows(ui, |r| {
            parallel_downloads_row(r, f);
            play_all_limit_row(r, f);
            let limit = form_play_all_limit(f);
            if let Err(e) = &limit {
                r.content(|ui| ui.label(RichText::new(e).color(theme::WARN)));
            }
            for d in found {
                r.row(&d.friendly_name, Some(d.manufacturer.as_str()), |ui| {
                    if ui
                        .add_enabled_ui(limit.is_ok(), |ui| {
                            widgets::button_sized(
                                ui,
                                Some(icons::PLUS),
                                tr!("common-add"),
                                Kind::Secondary,
                                44.0,
                            )
                        })
                        .inner
                        .clicked()
                    {
                        save = Some(SourceConfig::Dlna(fp_sources::DlnaConfig {
                            parallel_downloads: f.parallel_downloads,
                            ..d.to_config(id.to_string())
                        }));
                    }
                });
            }
        });
    }
    save
}

/// The Parallel downloads switch of a server's form.
pub(super) fn parallel_downloads_row(r: &mut widgets::Rows, f: &mut SourceForm) {
    r.switch(
        tr!("source-parallel-downloads"),
        Some(tr!("source-parallel-downloads-on-desc")),
        &mut f.parallel_downloads,
    );
}

/// The form for a server or folder: where it is and how to sign in.
fn server_form(
    ui: &mut egui::Ui,
    f: &mut SourceForm,
    id: String,
    editing: Option<&SourceConfig>,
    actions: &mut Actions,
) -> Option<SourceConfig> {
    let mut save = None;
    let local = f.kind == SourceKind::Local;
    let smb = f.kind == SourceKind::Smb;
    let sftp = f.kind == SourceKind::Sftp;
    let nfs = f.kind == SourceKind::Nfs;
    let is_mb = f.kind == SourceKind::MediaBrowser;
    let share = smb || sftp || nfs || matches!(f.kind, SourceKind::WebDav | SourceKind::Http);
    if is_mb && f.use_quick_connect {
        poll_quick_connect(ui, f, actions);
    }
    widgets::rows(ui, |r| {
        r.row(
            tr!("source-name"),
            Some(tr!("source-name-desc-server")),
            |ui| name_field(ui, &mut f.name, name_hint(f.kind)),
        );
        if local {
            folder_rows(r, f, &[], actions);
        } else {
            r.row(tr!("source-address"), None, |ui| {
                text_field(ui, &mut f.address, address_hint(f.kind), false);
            });
        }
        if is_mb {
            r.row(
                tr!("source-sign-in-with"),
                Some(tr!("source-sign-in-with-desc")),
                |ui| {
                    if widgets::chip(ui, tr!("source-password"), !f.use_quick_connect).clicked() {
                        f.use_quick_connect = false;
                    }
                    if widgets::chip(ui, "Quick Connect", f.use_quick_connect).clicked() {
                        f.use_quick_connect = true;
                    }
                },
            );
        }
        if nfs {
            r.row(
                tr!("source-nfs-uid"),
                Some(tr!("source-nfs-ids-desc")),
                |ui| {
                    text_field(ui, &mut f.nfs_uid, &default_id(true), false);
                },
            );
            r.row(tr!("source-nfs-gid"), None, |ui| {
                text_field(ui, &mut f.nfs_gid, &default_id(false), false);
            });
            share_library_row(r, f);
            parallel_downloads_row(r, f);
        } else if !local {
            if is_mb && f.use_quick_connect {
                quick_connect_rows(r, f, actions);
            } else {
                r.row(
                    tr!("source-user-name"),
                    // SFTP always needs one.
                    (!sftp).then_some(tr!("source-user-name-desc")),
                    |ui| {
                        text_field(ui, &mut f.username, "", false);
                    },
                );
                r.row(tr!("source-password"), None, |ui| {
                    text_field(ui, &mut f.password, "", true);
                });
            }
            if sftp {
                key_rows(r, f, actions);
            }
            if !smb && !sftp {
                r.switch(
                    tr!("source-self-signed"),
                    Some(tr!("source-self-signed-desc")),
                    &mut f.insecure_tls,
                );
            }
            if share {
                share_library_row(r, f);
            }
            parallel_downloads_row(r, f);
            if is_mb {
                folders_library_row(r, f);
            }
        }
        if supports_play_all_limit(f.kind) {
            play_all_limit_row(r, f);
        }
    });
    ui.add_space(12.0);
    let built = build_config(f, id).map(|cfg| match editing {
        Some(old) => keep_hidden(cfg, old),
        None => cfg,
    });
    ui.horizontal(|ui| match built {
        Ok(cfg) => {
            if widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary).clicked()
            {
                save = Some(cfg);
            }
        }
        Err(e) => {
            ui.add_enabled_ui(false, |ui| {
                widgets::button(ui, Some(icons::CHECK), tr!("common-save"), Kind::Primary)
            });
            if !f.address.is_empty() {
                ui.label(RichText::new(e).color(theme::WARN));
            }
        }
    });
    if !nfs && (!is_mb || !f.use_quick_connect) {
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr!("source-passwords-note"))
                .font(theme::font(Weight::Regular, 15.0))
                .color(theme::TEXT_3),
        );
    }
    if let Some(old) = editing.filter(|c| c.is_library()) {
        videos_rows(ui, old.id(), actions);
    }
    save
}

/// What a blank NFS user (or group) ID sends: this process's.
fn default_id(user: bool) -> String {
    let (uid, gid) = fp_sources::nfs::default_ids();
    if user { uid } else { gid }.to_string()
}

/// While a pairing code shows, asks the server every few seconds whether
/// it was approved.
fn poll_quick_connect(ui: &egui::Ui, f: &mut SourceForm, actions: &mut Actions) {
    if let QuickConnect::Waiting { secret, polled, .. } = &mut f.quick_connect {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
        if polled.elapsed() >= std::time::Duration::from_secs(2) {
            *polled = std::time::Instant::now();
            actions.push(SourceAction::QuickConnectPoll {
                address: f.address.clone(),
                secret: secret.clone(),
                insecure_tls: f.insecure_tls,
            });
        }
    }
}

/// Signing in with Quick Connect: get a code, wait for it, or done.
fn quick_connect_rows(r: &mut widgets::Rows, f: &mut SourceForm, actions: &mut Actions) {
    let state = f.quick_connect.clone();
    if let QuickConnect::Authorized { .. } = state {
        r.row(
            "Quick Connect",
            Some(tr!("quick-connect-authorized-desc")),
            |ui| {
                if widgets::button_sized(ui, None, tr!("common-clear"), Kind::Secondary, 36.0)
                    .clicked()
                {
                    f.quick_connect = QuickConnect::Idle;
                }
                ui.label(
                    RichText::new(format!(
                        "{}  {}",
                        icons::CHECK_CIRCLE,
                        tr!("quick-connect-authorized")
                    ))
                    .font(theme::font(Weight::SemiBold, 17.0))
                    .color(theme::OK),
                );
            },
        );
    } else if let QuickConnect::Waiting { code, .. } = state {
        r.row(
            tr!("quick-connect-code"),
            Some(tr!("quick-connect-code-desc")),
            |ui| {
                if widgets::button_sized(ui, None, tr!("common-cancel"), Kind::Secondary, 36.0)
                    .clicked()
                {
                    f.quick_connect = QuickConnect::Idle;
                }
                ui.label(RichText::new(tr!("quick-connect-waiting")).color(theme::TEXT_3));
                ui.spinner();
                let spaced: String = code
                    .chars()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                ui.label(
                    RichText::new(spaced)
                        .font(theme::font(Weight::Bold, 26.0))
                        .color(theme::ACCENT),
                );
            },
        );
    } else {
        let desc = if let QuickConnect::Failed(err) = &state {
            tr!("quick-connect-error", error = err.as_str())
        } else {
            tr!("quick-connect-desc").to_string()
        };
        let requesting = state == QuickConnect::Requesting;
        r.row("Quick Connect", Some(&desc), |ui| {
            let can_initiate = !f.address.trim().is_empty() && !requesting;
            if ui
                .add_enabled_ui(can_initiate, |ui| {
                    widgets::button(
                        ui,
                        Some(icons::KEY_RETURN),
                        tr!("quick-connect-get-code"),
                        Kind::Secondary,
                    )
                })
                .inner
                .clicked()
            {
                f.quick_connect = QuickConnect::Requesting;
                actions.push(SourceAction::QuickConnectInitiate {
                    address: f.address.clone(),
                    insecure_tls: f.insecure_tls,
                });
            }
            if requesting {
                ui.label(RichText::new(tr!("settings-device-connecting")).color(theme::TEXT_3));
                ui.spinner();
            }
        });
    }
}

/// The form filled in from a saved source, to edit it.
pub fn edit_form(cfg: &SourceConfig) -> SourceForm {
    let mut f = SourceForm {
        editing: Some(cfg.clone()),
        kind: cfg.kind(),
        name: cfg.name().to_string(),
        use_quick_connect: false,
        library: cfg.share_library().unwrap_or_default(),
        ..SourceForm::default()
    };
    let mut creds = |c: &Option<Credentials>| {
        if let Some(c) = c {
            f.username = c.username.clone();
            f.password = c.password.clone();
        }
    };
    match cfg {
        SourceConfig::Local(c) => f.address = c.root.display().to_string(),
        SourceConfig::Library(c) => f.address = library_address(c),
        SourceConfig::Http(c) | SourceConfig::WebDav(c) => {
            creds(&c.credentials);
            f.address = c.url.clone();
            f.insecure_tls = c.insecure_tls;
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::Dlna(c) => {
            f.address = c.location.clone();
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::AddOn(c) => {
            f.add_on = AddOnForm::of(c);
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::Plex(c) => {
            f.address = c.url.clone();
            f.insecure_tls = c.insecure_tls;
            f.parallel_downloads = c.parallel_downloads;
            f.folders_library = c.folders_library;
            f.plex.manual = c.auth.is_none();
            f.plex.token = c.access_token.clone();
            f.plex.connection = plex::ConnectionMode::from_config(c);
            f.plex.selected = Some(c.clone());
            f.plex.state = plex::LinkState::Connected;
        }
        SourceConfig::DeoVr(c) | SourceConfig::HereSphere(c) => {
            creds(&c.credentials);
            f.address = c.url.clone();
            f.insecure_tls = c.insecure_tls;
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::Smb(c) => {
            creds(&c.credentials);
            f.address = fp_sources::smb::smb_url(&c.host, c.port, &c.share, &c.path);
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::Sftp(c) => {
            creds(&c.credentials);
            f.address = fp_sources::sftp::sftp_url(&c.host, c.port, &c.path);
            f.key_file = c
                .key_file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            f.key_passphrase = c.key_passphrase.clone();
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::Nfs(c) => {
            f.address = fp_sources::nfs::nfs_url(&c.host, c.port, &c.export);
            f.nfs_uid = c.uid.map(|u| u.to_string()).unwrap_or_default();
            f.nfs_gid = c.gid.map(|g| g.to_string()).unwrap_or_default();
            f.parallel_downloads = c.parallel_downloads;
        }
        SourceConfig::MediaBrowser(c) => {
            creds(&c.credentials);
            f.address = c.url.clone();
            f.insecure_tls = c.insecure_tls;
            f.parallel_downloads = c.parallel_downloads;
            f.folders_library = c.folders_library;
            // Signed in with Quick Connect: kept until cleared.
            if c.credentials.is_none() {
                f.use_quick_connect = true;
                if let Some(token) = &c.access_token {
                    f.quick_connect = QuickConnect::Authorized {
                        token: token.clone(),
                        user_id: c.user_id.clone(),
                    };
                }
            }
        }
    }
    f
}

/// A library's folder as its form shows it: the path, or while its card is
/// out, the card's name and the folder on it.
fn library_address(c: &fp_sources::LibraryConfig) -> String {
    let root = c.root();
    if fp_core::volume::resolve(&root).is_some() {
        crate::services::libraries::display_location(&root)
    } else {
        SourceConfig::Library(c.clone()).address()
    }
}

/// What the form doesn't show, kept from the source being edited.
fn keep_hidden(mut new: SourceConfig, old: &SourceConfig) -> SourceConfig {
    match (&mut new, old) {
        (SourceConfig::DeoVr(n), SourceConfig::DeoVr(o))
        | (SourceConfig::HereSphere(n), SourceConfig::HereSphere(o)) => n.max_height = o.max_height,
        (SourceConfig::MediaBrowser(n), SourceConfig::MediaBrowser(o)) => {
            n.max_height = o.max_height;
        }
        // The same server keeps the key trusted for it.
        (SourceConfig::Sftp(n), SourceConfig::Sftp(o))
            if n.host.eq_ignore_ascii_case(&o.host)
                && n.port.unwrap_or(22) == o.port.unwrap_or(22) =>
        {
            n.host_key = o.host_key.clone();
        }
        _ => {}
    }
    new
}

/// A library's folder, to browse for, with `offered` to pick from.
fn folder_rows(
    r: &mut widgets::Rows,
    f: &mut SourceForm,
    offered: &[std::path::PathBuf],
    actions: &mut Actions,
) {
    r.row(tr!("sources-folder"), None, |ui| {
        text_field(ui, &mut f.address, address_hint(f.kind), false);
    });
    let browse = browse_row(r, |ui| {
        for folder in offered {
            let text = folder.display().to_string();
            if widgets::chip_icon(ui, Some(icons::FOLDER_SIMPLE), &text, false).clicked() {
                f.address = text;
            }
        }
    });
    if browse {
        choose(f, Pick::Folder, actions);
    }
}

/// Under a field for the path of a folder or file on the headset: a button
/// to browse for it, then the ones `offered` puts there. Whether to browse.
pub(super) fn browse_row(r: &mut widgets::Rows, offered: impl FnOnce(&mut egui::Ui)) -> bool {
    r.content(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            let browse = widgets::button_sized(
                ui,
                Some(icons::FOLDER_OPEN),
                tr!("sources-browse"),
                Kind::Secondary,
                40.0,
            )
            .clicked();
            offered(ui);
            browse
        })
        .inner
    })
}

/// Opens the folder browser over the form, for one of its fields.
pub(super) fn choose(f: &mut SourceForm, what: Pick, actions: &mut Actions) {
    let path = match what {
        Pick::Folder => &f.address,
        Pick::KeyFile => &f.key_file,
        Pick::AddOn => "",
    };
    let (picker, list) = PathPicker::open(what, path);
    f.picker = Some(picker);
    if let Some(list) = list {
        actions.push(list);
    }
}

/// An SFTP source's private key file, with the key files found on the
/// headset to pick from, and its passphrase.
fn key_rows(r: &mut widgets::Rows, f: &mut SourceForm, actions: &mut Actions) {
    let found = f.key_files.get_or_insert_with(|| {
        fp_sources::sftp::key_files()
            .into_iter()
            .map(|p| p.display().to_string())
            .collect()
    });
    let key_file = &mut f.key_file;
    r.row(
        tr!("source-key-file"),
        Some(tr!("source-key-file-desc")),
        |ui| {
            let hint = if cfg!(windows) {
                r"C:\Users\You\.ssh\id_ed25519"
            } else if fp_core::on_a_pc() {
                "/home/you/.ssh/id_ed25519"
            } else {
                "/home/steamos/.ssh/id_ed25519"
            };
            text_field(ui, key_file, hint, false);
        },
    );
    let browse = browse_row(r, |ui| {
        let home = fp_core::dirs::home()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default();
        for path in found.iter() {
            let picked = *key_file == *path;
            let label = match path.strip_prefix(&home) {
                Some(rest) if !home.is_empty() => format!("~{rest}"),
                _ => path.clone(),
            };
            if widgets::chip_icon(ui, Some(icons::KEY), &label, picked).clicked() {
                *key_file = if picked { String::new() } else { path.clone() };
            }
        }
    });
    if browse {
        choose(f, Pick::KeyFile, actions);
    }
    let path = f.key_file.trim();
    if f.key_locked
        .as_ref()
        .is_none_or(|(checked, _)| checked != path)
    {
        let locked = (!path.is_empty())
            .then(|| fp_sources::sftp::key_is_locked(std::path::Path::new(path)))
            .flatten();
        f.key_locked = Some((path.to_string(), locked));
    }
    // A passphrase for a file that can't be read yet stays in view.
    let ask = match key_locked(f) {
        Some(locked) => locked,
        None => !path.is_empty() && !f.key_passphrase.is_empty(),
    };
    if ask {
        r.row(
            tr!("source-key-passphrase"),
            Some(tr!("source-key-passphrase-desc")),
            |ui| text_field(ui, &mut f.key_passphrase, "", true),
        );
    }
}

/// Whether the form's key file is password-protected, as last checked;
/// `None` when unknown.
fn key_locked(f: &SourceForm) -> Option<bool> {
    f.key_locked
        .as_ref()
        .filter(|(checked, _)| checked == f.key_file.trim())
        .and_then(|(_, locked)| *locked)
}

/// Builds a source configuration from the form, validating the address.
pub fn build_config(f: &SourceForm, id: String) -> Result<SourceConfig, String> {
    form_play_all_limit(f)?;
    if f.kind == SourceKind::AddOn {
        return add_on_form::build(f, id);
    }
    if f.kind == SourceKind::Plex {
        return f
            .plex
            .selected
            .clone()
            .map(SourceConfig::Plex)
            .ok_or_else(|| tr!("plex-test-required").into());
    }
    let address = f.address.trim().to_string();
    if address.is_empty() {
        return Err(tr!("source-error-no-address").into());
    }
    let credentials = (!f.username.trim().is_empty())
        .then(|| Credentials::new(f.username.trim(), f.password.clone()));
    let default_name = |a: &str| {
        let host = a.split("://").nth(1).unwrap_or(a);
        host.split(['/', ':']).next().unwrap_or(host).to_string()
    };
    let name = if f.name.trim().is_empty() {
        default_name(&address)
    } else {
        f.name.trim().to_string()
    };
    let http_url = |a: &str| -> Result<String, String> {
        let url = urlutil::with_http_scheme(a.trim_end_matches('/'));
        if urlutil::is_http_url(&url) {
            Ok(url)
        } else {
            Err(tr!("source-error-http").into())
        }
    };
    Ok(match f.kind {
        SourceKind::Local | SourceKind::Library => {
            let path = std::path::Path::new(&address);
            let name = if f.name.trim().is_empty() {
                crate::services::libraries::default_name(path)
            } else {
                f.name.trim().to_string()
            };
            // Unchanged: kept as it is, also while its card is out.
            if let Some(SourceConfig::Library(old)) = &f.editing
                && address == library_address(old)
            {
                return Ok(SourceConfig::Library(fp_sources::LibraryConfig {
                    name,
                    ..old.clone()
                }));
            }
            SourceConfig::Library(
                crate::services::libraries::config_for(id, name, path)
                    .map_err(crate::errors::folder)?,
            )
        }
        SourceKind::Http | SourceKind::WebDav => {
            let c = fp_sources::HttpConfig {
                id,
                name,
                url: http_url(&address)?,
                credentials,
                insecure_tls: f.insecure_tls,
                parallel_downloads: f.parallel_downloads,
                library: f.library,
            };
            if f.kind == SourceKind::Http {
                SourceConfig::Http(c)
            } else {
                SourceConfig::WebDav(c)
            }
        }
        SourceKind::DeoVr | SourceKind::HereSphere => {
            let c = fp_sources::FeedConfig {
                id,
                name,
                url: http_url(&address)?,
                credentials,
                insecure_tls: f.insecure_tls,
                parallel_downloads: f.parallel_downloads,
                max_height: None,
            };
            if f.kind == SourceKind::DeoVr {
                SourceConfig::DeoVr(c)
            } else {
                SourceConfig::HereSphere(c)
            }
        }
        SourceKind::Smb => {
            let rest = address
                .strip_prefix("smb://")
                .unwrap_or(&address)
                .trim_start_matches(['/', '\\'])
                .replace('\\', "/");
            let mut parts = rest.splitn(3, '/');
            let hostport = parts.next().unwrap_or_default().to_string();
            let share = parts.next().unwrap_or_default().to_string();
            let path = parts
                .next()
                .unwrap_or_default()
                .trim_end_matches('/')
                .to_string();
            // No share: the whole server, which lists its shares.
            if hostport.is_empty() {
                return Err(tr!("source-error-smb").into());
            }
            let (host, port) = match hostport.rsplit_once(':') {
                Some((h, p)) => (
                    h.to_string(),
                    Some(
                        p.parse::<u16>()
                            .map_err(|_| tr!("source-error-port").to_string())?,
                    ),
                ),
                None => (hostport, None),
            };
            SourceConfig::Smb(fp_sources::SmbConfig {
                id,
                name,
                host,
                port,
                share,
                path,
                credentials,
                parallel_downloads: f.parallel_downloads,
                library: f.library,
            })
        }
        SourceKind::Sftp => {
            let a = fp_sources::sftp::SftpAddress::parse(&address)
                .map_err(|_| tr!("source-error-sftp").to_string())?;
            // The user in the address when the field is left empty.
            let user = Some(f.username.trim().to_string())
                .filter(|u| !u.is_empty())
                .or(a.user)
                .ok_or_else(|| tr!("source-error-sftp-user").to_string())?;
            let key_file = Some(f.key_file.trim())
                .filter(|k| !k.is_empty())
                .map(std::path::PathBuf::from);
            if key_file.is_none() && f.password.is_empty() {
                return Err(tr!("source-error-sftp-sign-in").into());
            }
            let locked = key_locked(f);
            if locked == Some(true) && f.key_passphrase.is_empty() {
                return Err(tr!("source-error-key-passphrase").into());
            }
            SourceConfig::Sftp(fp_sources::SftpConfig {
                id,
                name: if f.name.trim().is_empty() {
                    a.host.clone()
                } else {
                    name
                },
                host: a.host,
                port: a.port,
                path: a.path,
                credentials: Some(Credentials::new(user, f.password.clone())),
                key_passphrase: if key_file.is_some() && locked != Some(false) {
                    f.key_passphrase.clone()
                } else {
                    String::new()
                },
                key_file,
                host_key: None,
                parallel_downloads: f.parallel_downloads,
                library: f.library,
            })
        }
        SourceKind::Nfs => {
            let loc = fp_sources::nfs::NfsLocation::parse(&if address.contains("://") {
                address.clone()
            } else {
                // `nas:/volume1/videos`, as mount and /etc/fstab write it.
                format!("nfs://{}", address.replacen(":/", "/", 1))
            })
            .map_err(|_| tr!("source-error-nfs").to_string())?;
            let id_field = |value: &str| -> Result<Option<u32>, String> {
                let value = value.trim();
                if value.is_empty() {
                    return Ok(None);
                }
                value
                    .parse()
                    .map(Some)
                    .map_err(|_| tr!("source-error-nfs-id").to_string())
            };
            SourceConfig::Nfs(fp_sources::NfsConfig {
                id,
                name,
                // `nfs://nas` is the whole server, `nfs://nas/` (and
                // `nas:/`) its export `/`.
                export: if loc.path.is_empty() && loc.export.is_none() {
                    String::new()
                } else {
                    format!("/{}", loc.path.join("/"))
                },
                host: loc.host,
                port: loc.port,
                uid: id_field(&f.nfs_uid)?,
                gid: id_field(&f.nfs_gid)?,
                parallel_downloads: f.parallel_downloads,
                library: f.library,
            })
        }
        SourceKind::MediaBrowser => {
            let (credentials, access_token, user_id) = if f.use_quick_connect {
                match &f.quick_connect {
                    QuickConnect::Authorized { token, user_id } => {
                        (None, Some(token.clone()), user_id.clone())
                    }
                    QuickConnect::Waiting { .. } => {
                        return Err(tr!("source-error-approve-code").into());
                    }
                    _ => return Err(tr!("source-error-get-code").into()),
                }
            } else if credentials.is_none() {
                return Err(tr!("source-error-credentials").into());
            } else {
                (credentials, None, None)
            };
            SourceConfig::MediaBrowser(fp_sources::MediaBrowserConfig {
                id,
                name,
                url: http_url(&address)?,
                credentials,
                insecure_tls: f.insecure_tls,
                parallel_downloads: f.parallel_downloads,
                folders_library: f.folders_library,
                max_height: None,
                access_token,
                user_id,
            })
        }
        SourceKind::Plex | SourceKind::AddOn => return Err(tr!("plex-test-required").into()),
        SourceKind::Dlna => {
            let Some(SourceConfig::Dlna(old)) = &f.editing else {
                return Err(tr!("source-error-pick-server").into());
            };
            // A device description is a resource URL, not a server root;
            // keep its trailing slash and query exactly as entered.
            let location = urlutil::with_http_scheme(&address);
            if !urlutil::is_http_url(&location) || urlutil::split_credentials(&location).is_err() {
                return Err(tr!("source-error-http").into());
            }
            let mut config = old.clone();
            config.name = name;
            config.parallel_downloads = f.parallel_downloads;
            if location != old.location {
                config.location = location;
                config.control_url = None;
                config.service_type = None;
            }
            SourceConfig::Dlna(config)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A password or token, made at run time, for code scanning.
    fn secret() -> String {
        std::process::id().to_string()
    }

    #[test]
    fn editing_dlna_keeps_identity_and_refreshes_control_after_an_address_change() {
        let saved = fp_sources::DlnaConfig {
            id: "living-room".into(),
            name: "Living room".into(),
            location: "http://old.example:8200/description/".into(),
            control_url: Some("http://old.example:8200/control/content".into()),
            service_type: Some("urn:schemas-upnp-org:service:ContentDirectory:1".into()),
            parallel_downloads: false,
        };
        let mut form = edit_form(&SourceConfig::Dlna(saved.clone()));
        assert_eq!(form.address, saved.location);
        form.name = "  Media server  ".into();
        let renamed = build_config(&form, "unused-new-id".into()).unwrap();
        assert_eq!(
            renamed,
            SourceConfig::Dlna(fp_sources::DlnaConfig {
                name: "Media server".into(),
                ..saved.clone()
            })
        );

        form.address = " https://new.example:8443/device.xml?instance=2 ".into();
        assert_eq!(
            build_config(&form, "unused-new-id".into()).unwrap(),
            SourceConfig::Dlna(fp_sources::DlnaConfig {
                id: saved.id.clone(),
                name: "Media server".into(),
                location: "https://new.example:8443/device.xml?instance=2".into(),
                control_url: None,
                service_type: None,
                parallel_downloads: false,
            })
        );
        for address in ["", "ftp://new.example/device.xml", "http://"] {
            form.address = address.into();
            assert!(build_config(&form, saved.id.clone()).is_err(), "{address}");
        }

        // Adding still goes through discovery rather than this edit form.
        form.address = "http://new.example/device.xml".into();
        form.editing = None;
        assert!(build_config(&form, "new-server".into()).is_err());
    }

    #[test]
    fn editing_a_linked_plex_source_keeps_code_sign_in_without_a_device_key() {
        let mut cfg = fp_sources::PlexConfig {
            id: "plex".into(),
            name: "Plex".into(),
            url: "https://server.plex.direct:32400".into(),
            machine_identifier: "machine".into(),
            access_token: secret(),
            connections: Vec::new(),
            auth: Some(fp_sources::plex::auth::PlexCredentials::manual(
                secret(),
                "linked-client".into(),
            )),
            insecure_tls: false,
            parallel_downloads: false,
            folders_library: false,
            max_height: None,
            local_only: false,
            allow_relay: true,
        };
        let saved = SourceConfig::Plex(cfg.clone());
        let form = edit_form(&saved);
        assert!(!form.plex.manual);
        assert!(matches!(form.plex.state, plex::LinkState::Connected));
        assert_eq!(form.plex.selected.as_ref(), Some(&cfg));
        assert_eq!(form.editing.as_ref(), Some(&saved));

        cfg.auth = None;
        assert!(edit_form(&SourceConfig::Plex(cfg)).plex.manual);
    }

    #[test]
    fn form_validation() {
        let mut f = SourceForm {
            kind: SourceKind::Smb,
            address: "smb://nas:1445/videos/vr".into(),
            ..Default::default()
        };
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::Smb(c) => {
                assert_eq!(
                    (c.host.as_str(), c.port, c.share.as_str(), c.path.as_str()),
                    ("nas", Some(1445), "videos", "vr")
                );
                assert_eq!(c.name, "nas");
            }
            other => panic!("{other:?}"),
        }
        // The whole server, by address or as Windows writes it.
        for address in ["smb://192.168.0.10/", "smb://192.168.0.10", "\\\\nas"] {
            f.address = address.into();
            match build_config(&f, "x".into()).unwrap() {
                SourceConfig::Smb(c) => {
                    assert!(c.share.is_empty() && c.path.is_empty(), "{address}: {c:?}");
                    assert!(!c.host.is_empty(), "{address}");
                }
                other => panic!("{other:?}"),
            }
        }
        f.address = "smb://".into();
        assert!(build_config(&f, "x".into()).is_err());
        // NFS, as a URL or as mount writes it, with optional IDs.
        f.kind = SourceKind::Nfs;
        for address in [
            "nfs://nas:2049/volume1/My%20Videos/",
            "nas:/volume1/My Videos",
        ] {
            f.address = address.into();
            match build_config(&f, "x".into()).unwrap() {
                SourceConfig::Nfs(c) => {
                    assert_eq!(c.host, "nas", "{address}");
                    assert_eq!(c.export, "/volume1/My Videos", "{address}");
                    assert_eq!((c.uid, c.gid), (None, None));
                    assert_eq!(c.name, "nas");
                }
                other => panic!("{other:?}"),
            }
        }
        // `nfs://nas/` and `nas:/` are the export `/`, `nfs://nas` the
        // whole server; each shows again as it was typed.
        for (address, export, shown) in [
            ("nfs://nas/", "/", "nfs://nas/"),
            ("nas:/", "/", "nfs://nas/"),
            ("nfs://nas", "", "nfs://nas"),
        ] {
            f.address = address.into();
            match build_config(&f, "x".into()).unwrap() {
                SourceConfig::Nfs(c) => {
                    assert_eq!(c.export, export, "{address}");
                    assert_eq!(edit_form(&SourceConfig::Nfs(c)).address, shown);
                }
                other => panic!("{other:?}"),
            }
        }
        f.address = "nfs://nas".into();
        f.nfs_uid = "1026".into();
        f.nfs_gid = "100".into();
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::Nfs(c) => {
                assert!(c.export.is_empty());
                assert_eq!((c.uid, c.gid), (Some(1026), Some(100)));
                let form = edit_form(&SourceConfig::Nfs(c.clone()));
                assert_eq!(form.address, "nfs://nas");
                assert_eq!(
                    (form.nfs_uid.as_str(), form.nfs_gid.as_str()),
                    ("1026", "100")
                );
            }
            other => panic!("{other:?}"),
        }
        f.nfs_uid = "me".into();
        assert!(build_config(&f, "x".into()).is_err());
        f.nfs_uid.clear();
        f.nfs_gid.clear();
        f.address = "nfs://".into();
        assert!(build_config(&f, "x".into()).is_err());

        // SFTP: the user from the address, and a password or a key file.
        let mut f = SourceForm {
            kind: SourceKind::Sftp,
            address: "sftp://me@pc.local:2222/~/Videos".into(),
            ..Default::default()
        };
        assert!(build_config(&f, "x".into()).is_err(), "no way to sign in");
        f.key_file = "/home/steamos/.ssh/desktop.ppk".into();
        f.key_passphrase = secret();
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::Sftp(c) => {
                assert_eq!(
                    (c.host.as_str(), c.port, c.path.as_str(), c.name.as_str()),
                    ("pc.local", Some(2222), "~/Videos", "pc.local")
                );
                assert_eq!(c.credentials.unwrap().username, "me");
                assert_eq!(c.key_passphrase, secret());
            }
            other => panic!("{other:?}"),
        }
        // A password-protected key needs its passphrase; an open one keeps none.
        let path = f.key_file.clone();
        f.key_locked = Some((path.clone(), Some(true)));
        f.key_passphrase.clear();
        assert!(build_config(&f, "x".into()).is_err(), "no passphrase");
        f.key_locked = Some((path, Some(false)));
        f.key_passphrase = secret();
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::Sftp(c) => assert!(c.key_passphrase.is_empty()),
            other => panic!("{other:?}"),
        }
        f.address = "sftp://pc.local/".into();
        assert!(build_config(&f, "x".into()).is_err(), "no user");
        f.username = "you".into();
        f.key_file.clear();
        // Not a literal: CodeQL reports literal passwords, even in tests.
        f.password = std::process::id().to_string();
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::Sftp(c) => {
                assert!(c.key_file.is_none() && c.key_passphrase.is_empty());
                assert_eq!(c.path, "");
            }
            other => panic!("{other:?}"),
        }
        f.kind = SourceKind::DeoVr;
        f.address = "192.168.1.5:9999/deovr".into();
        f.username = "me".into();
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::DeoVr(c) => {
                assert_eq!(c.url, "http://192.168.1.5:9999/deovr");
                assert!(c.credentials.is_some());
            }
            other => panic!("{other:?}"),
        }
        f.kind = SourceKind::Library;
        f.address = "relative/path".into();
        assert!(build_config(&f, "x".into()).is_err());
        let dir = std::env::temp_dir();
        f.address = dir.join("fpx-no-such-folder").display().to_string();
        assert!(build_config(&f, "x".into()).is_err(), "no such folder");
        f.address = dir.display().to_string();
        f.name.clear();
        match build_config(&f, "x".into()).unwrap() {
            SourceConfig::Library(c) => {
                assert_eq!((c.folder.as_path(), c.card), (dir.as_path(), None));
                assert_eq!(c.name, dir.file_name().unwrap().to_string_lossy());
            }
            other => panic!("{other:?}"),
        }

        // MediaBrowser validation
        f.kind = SourceKind::MediaBrowser;
        f.address = "192.168.1.10:8096/".into();
        f.username.clear();
        f.password.clear();
        f.quick_connect = QuickConnect::Idle;
        assert!(build_config(&f, "mb-1".into()).is_err());

        f.quick_connect = QuickConnect::Authorized {
            token: secret(),
            user_id: Some("user_123".into()),
        };
        match build_config(&f, "mb-1".into()).unwrap() {
            SourceConfig::MediaBrowser(c) => {
                assert_eq!(c.url, "http://192.168.1.10:8096");
                assert_eq!(c.name, "192.168.1.10");
                assert_eq!(c.access_token, Some(secret()));
                assert_eq!(c.user_id.as_deref(), Some("user_123"));
                assert!(c.credentials.is_none());
            }
            other => panic!("{other:?}"),
        }

        // MediaBrowser with username/password
        f.use_quick_connect = false;
        f.quick_connect = QuickConnect::Idle;
        assert!(build_config(&f, "mb-2".into()).is_err());
        f.username = "alice".into();
        f.password = secret();
        match build_config(&f, "mb-2".into()).unwrap() {
            SourceConfig::MediaBrowser(c) => {
                assert_eq!(c.url, "http://192.168.1.10:8096");
                assert!(c.credentials.is_some());
                assert!(c.access_token.is_none());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn editing_gives_back_what_was_saved() {
        use fp_sources::{FeedConfig, HttpConfig, MediaBrowserConfig, SmbConfig};
        let creds = Some(Credentials::new("bob", secret()));
        let saved = [
            SourceConfig::Smb(SmbConfig {
                id: "s".into(),
                name: "NAS".into(),
                host: "nas".into(),
                port: Some(1445),
                share: "videos".into(),
                path: "vr".into(),
                credentials: creds.clone(),
                parallel_downloads: false,
                library: true,
            }),
            SourceConfig::WebDav(HttpConfig {
                id: "w".into(),
                name: "Cloud".into(),
                url: "https://nas/dav".into(),
                credentials: creds.clone(),
                insecure_tls: true,
                parallel_downloads: false,
                library: true,
            }),
            SourceConfig::DeoVr(FeedConfig {
                id: "d".into(),
                name: "Feed".into(),
                url: "http://x:9999/deovr".into(),
                credentials: None,
                insecure_tls: false,
                parallel_downloads: false,
                max_height: Some(2160),
            }),
            SourceConfig::MediaBrowser(MediaBrowserConfig {
                id: "j".into(),
                name: "Jellyfin".into(),
                url: "http://jf:8096".into(),
                credentials: None,
                insecure_tls: false,
                parallel_downloads: false,
                folders_library: false,
                max_height: None,
                access_token: Some(secret()),
                user_id: Some("u".into()),
            }),
            SourceConfig::Library(fp_sources::LibraryConfig {
                id: "l".into(),
                name: "Private".into(),
                folder: "/home/deck/Private".into(),
                card: None,
            }),
            // On a card that is out.
            SourceConfig::Library(fp_sources::LibraryConfig {
                id: "c".into(),
                name: "Clips".into(),
                folder: "Clips".into(),
                card: Some(fp_sources::CardRef {
                    id: "0000-0000".into(),
                    label: "SDCARD".into(),
                }),
            }),
        ];
        for c in saved {
            let f = edit_form(&c);
            assert_eq!(f.editing.as_ref(), Some(&c));
            let back = build_config(&f, c.id().into()).map(|n| keep_hidden(n, &c));
            assert_eq!(back.as_ref(), Ok(&c), "{c:?}");
        }
    }
}
