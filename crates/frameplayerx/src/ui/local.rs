//! What the headset holds: On this device, its folders and drives to
//! browse, and libraries, folders on it or a card, and shares, whose videos
//! are scanned (probed, so every filter and order works).

use super::theme::{self, Weight};
use super::widgets::{self, Kind, ListArea, Tip};
use super::{Browse, LibraryGrid, ServerKey, View, icons};
use super::{FolderAction, QueueAction, SourceAction, page};
use egui::{Align, Layout, RichText};
use fp_library::Sort;

/// On this device: its folders and drives.
#[derive(Default)]
pub struct LocalView {
    /// The folder being browsed, else the list of places.
    pub folder: Option<Browse>,
}

/// The name of the headset's folder or drive `source`.
pub fn root_name(source: &str) -> String {
    crate::services::builtin_sources()
        .into_iter()
        .find(|c| c.id() == source)
        .map(|c| c.name().to_string())
        .unwrap_or_default()
}

/// The headset's folders under the way to them, `trail`; what was pressed
/// on the header.
pub fn page(
    ui: &mut egui::Ui,
    v: &mut View,
    trail: &[String],
    l: &mut LocalView,
) -> Option<page::Go> {
    if let Some(b) = l.folder.as_mut() {
        return super::folders::page(ui, v, trail, b);
    }
    let go = page::trail_header(ui, trail, Some(tr!("sources-local-desc")), |_| {});
    if let Some((folder, list)) = place_list(ui, &places()) {
        l.folder = Some(folder);
        v.actions.push(list);
    }
    go
}

/// A library: its videos, or its folders.
pub struct LibraryView {
    /// Showing the folders rather than the videos.
    pub folders: bool,
    pub grid: LibraryGrid,
    /// The folder being browsed in the folders tab.
    pub folder: Option<Browse>,
    /// Why the last scan of a share failed.
    pub error: Option<String>,
    /// The key its SFTP server shows in place of the trusted one.
    pub new_key: Option<ServerKey>,
}

impl LibraryView {
    pub fn new(source: &str) -> LibraryView {
        LibraryView {
            folders: false,
            grid: LibraryGrid::of(source),
            folder: None,
            error: None,
            new_key: None,
        }
    }
}

/// Library `source`'s page under the way to it, `trail`; what was pressed
/// on the header.
pub fn library_page(
    ui: &mut egui::Ui,
    v: &mut View,
    source: &str,
    trail: &[String],
    l: &mut LibraryView,
) -> Option<page::Go> {
    let Some(cfg) = v.services.source_config(source).filter(|c| c.is_library()) else {
        return Some(page::Go::To(0));
    };
    // The headset's or a card's folder; none for a share.
    let folder = match cfg {
        fp_sources::SourceConfig::Library(l) => Some(l),
        _ => None,
    };
    let present = folder.is_none_or(crate::services::libraries::present);
    let card = folder
        .and_then(|l| l.card.as_ref())
        .map_or("", |c| c.label.as_str())
        .to_string();
    let address = match folder {
        Some(l) => crate::services::libraries::display_location(&l.root()),
        None => cfg.address(),
    };
    let share = folder.is_none();
    let scanning = v.state.sources.scans.get(source).cloned();
    if l.folders
        && let Some(b) = l.folder.as_mut()
    {
        return super::folders::page(ui, v, trail, b);
    }
    let subtitle = match &scanning {
        Some(s) => s.clone(),
        None if !present => tr!("local-not-inserted", card = card.as_str()),
        None => address,
    };
    let back = page::trail_header(ui, trail, Some(&subtitle), |ui| {
        if widgets::button_sized(
            ui,
            Some(icons::ARROWS_CLOCKWISE),
            tr!("local-scan-now"),
            Kind::Secondary,
            44.0,
        )
        .tip(tr!("local-scan-now-tip"))
        .clicked()
        {
            v.actions.push(SourceAction::Rescan {
                source: source.to_string(),
                force: false,
            });
        }
        if l.grid.total > 0
            && widgets::button_sized(
                ui,
                Some(icons::PLAY),
                tr!("common-play-all"),
                Kind::Secondary,
                44.0,
            )
            .clicked()
        {
            let reqs = super::library::play_all(v, &l.grid);
            v.actions.push(QueueAction::PlayAll(reqs, 0));
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        widgets::chip_icon(ui, Some(icons::FILM_STRIP), tr!("local-videos"), true);
        if widgets::chip_icon(ui, Some(icons::FOLDERS), tr!("local-folders"), false).clicked() {
            l.folders = true;
            l.folder = Some(Browse {
                source: source.to_string(),
                loading: true,
                ..Default::default()
            });
            v.actions.push(FolderAction::Browse {
                source: source.to_string(),
                location: None,
            });
        }
    });
    ui.add_space(8.0);
    if let Some(key) = &l.new_key {
        super::folders::new_key_card(ui, v, source, key);
        ui.add_space(8.0);
    } else if l.error.is_some() {
        page::status(ui, false, l.error.as_deref());
        ui.add_space(8.0);
    }
    let failed = l.error.is_some();
    super::library::grid_page(
        ui,
        v,
        ("library", source),
        &mut l.grid,
        &[
            (Sort::Added, tr!("sort-newest")),
            (Sort::Title, tr!("sort-title")),
            (Sort::Duration, tr!("filter-length")),
            (Sort::Rating, tr!("filter-rating")),
            (Sort::Random, tr!("sort-shuffle")),
        ],
        |ui, _| {
            let (title, body) = if scanning.is_some() {
                (tr!("local-scanning"), tr!("local-scanning-desc"))
            } else if !present {
                (
                    tr!("local-not-inserted-title"),
                    tr!("local-not-inserted-desc"),
                )
            } else if failed {
                return;
            } else if share {
                (tr!("local-empty"), tr!("local-empty-share-desc"))
            } else {
                (tr!("local-empty"), tr!("local-empty-usb-desc"))
            };
            page::empty_state(ui, icons::FILM_STRIP, title, body, |_| {});
        },
    );
    back
}

/// A place to browse the headset from.
pub(super) struct Place {
    pub icon: &'static str,
    pub name: String,
    /// The line under its name.
    pub desc: String,
    /// The source that lists it, and the location to list there, when that
    /// isn't the source's top.
    pub source: String,
    pub location: Option<String>,
    /// Its folder.
    pub root: std::path::PathBuf,
}

impl Place {
    /// Its folder, and what lists it.
    pub fn open(&self) -> (Browse, FolderAction) {
        let folder = Browse {
            source: self.source.clone(),
            location: self.location.clone(),
            loading: true,
            ..Default::default()
        };
        let list = FolderAction::Browse {
            source: self.source.clone(),
            location: self.location.clone(),
        };
        (folder, list)
    }
}

/// The places to browse: the home folder and the removable drives.
pub(super) fn places() -> Vec<Place> {
    let mounts = crate::platform::drives::removable_mounts();
    let drives = if mounts.is_empty() {
        tr!("local-no-drives").to_string()
    } else {
        mounts
            .iter()
            .map(fp_core::volume::Volume::name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    crate::services::builtin_sources()
        .into_iter()
        .filter_map(|c| {
            let desc = c.address();
            let fp_sources::SourceConfig::Local(c) = c else {
                return None;
            };
            let removable = c.id == crate::services::REMOVABLE_SOURCE;
            Some(Place {
                icon: if removable {
                    icons::USB
                } else {
                    icons::HARD_DRIVE
                },
                name: c.name,
                desc: if removable { drives.clone() } else { desc },
                source: c.id,
                location: None,
                root: c.root,
            })
        })
        .collect()
}

/// `places` listed; the folder of the one opened, and what lists it.
pub(super) fn place_list(ui: &mut egui::Ui, places: &[Place]) -> Option<(Browse, FolderAction)> {
    let mut opened = None;
    egui::ScrollArea::vertical()
        .id_salt("on-this-device")
        .auto_shrink(false)
        .show_list(ui, |ui| {
            widgets::card(ui, |ui| {
                for (i, place) in places.iter().enumerate() {
                    if i > 0 {
                        let x = ui.max_rect().x_range();
                        ui.painter().hline(
                            (x.min + 84.0)..=(x.max - 16.0),
                            ui.cursor().top(),
                            egui::Stroke::new(1.0_f32, theme::STROKE),
                        );
                    }
                    let mut open = false;
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 16.0;
                                let color = theme::ACCENT_HOVER;
                                super::sources::icon_tile(ui, place.icon, 52.0, color);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.label(
                                        RichText::new(&place.name)
                                            .font(theme::font(Weight::SemiBold, 19.0))
                                            .color(theme::TEXT),
                                    );
                                    ui.label(
                                        RichText::new(&place.desc)
                                            .font(theme::font(Weight::Regular, 15.0))
                                            .color(theme::TEXT_2),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    open = widgets::button_sized(
                                        ui,
                                        Some(icons::FOLDER_OPEN),
                                        tr!("sources-browse"),
                                        Kind::Secondary,
                                        44.0,
                                    )
                                    .clicked();
                                });
                            });
                        });
                    if open {
                        opened = Some(place.open());
                    }
                }
            });
        });
    opened
}
