//! Plex linking and connection checks run on jobs, tied to the open form.

use super::*;
use crate::ui::PlexAction;
use fp_sources::plex::auth::{PlexAuthClient, PlexCredentials, PlexHomeUser, PlexPin};
use ui::plex::{LinkState, PlexHome};

impl App {
    pub(super) fn plex_action(&mut self, a: PlexAction) {
        match a {
            PlexAction::LinkStart => self.plex_link_start(),
            PlexAction::LinkPoll { generation, pin } => self.plex_link_poll(generation, pin),
            PlexAction::Connect(config) => self.plex_connect(config),
            PlexAction::HomeUser { user, pin } => self.plex_home_user(user, pin),
        }
    }

    pub(super) fn plex_link_start(&mut self) {
        let generation = self.ui.sources.next_seq();
        let Some(f) = self
            .ui
            .sources
            .form
            .as_mut()
            .filter(|f| f.kind == fp_sources::SourceKind::Plex && !f.plex.manual)
        else {
            return;
        };
        f.plex.generation = generation;
        // A newly linked account must not inherit another principal's
        // history, queue or cached artwork under an existing source id.
        f.editing = None;
        f.plex.state = LinkState::Requesting;
        let client = self.services.device_identifier().to_string();
        self.jobs.spawn("plex-link", move || {
            Job::PlexInitiated(
                generation,
                PlexAuthClient::new()
                    .initiate(&client)
                    .map_err(|e| crate::errors::source(&e)),
            )
        });
    }

    pub(super) fn plex_link_poll(&mut self, generation: u64, pin: PlexPin) {
        let current = self.ui.sources.form.as_ref().is_some_and(|f| f.kind == fp_sources::SourceKind::Plex
            && !f.plex.manual
            && f.plex.generation == generation
            && matches!(&f.plex.state, LinkState::Waiting { pin: current, .. } if current.id == pin.id));
        if !current {
            return;
        }
        self.jobs.spawn("plex-poll", move || {
            let api = PlexAuthClient::new();
            let result = api
                .poll(&pin)
                .and_then(|credentials| {
                    credentials
                        .map(|c| {
                            let servers = api.resources(&c)?;
                            // Without a Plex Home, the account alone.
                            let users = api.home_users(&c).unwrap_or_else(|e| {
                                log::info!("no Plex Home members: {e}");
                                Vec::new()
                            });
                            Ok((c, servers, users))
                        })
                        .transpose()
                })
                .map_err(|e| crate::errors::source(&e));
            Job::PlexPolled(generation, Box::new(result))
        });
    }

    pub(super) fn plex_connect(&mut self, config: fp_sources::PlexConfig) {
        let generation = self.ui.sources.next_seq();
        let Some(f) = self
            .ui
            .sources
            .form
            .as_mut()
            .filter(|f| f.kind == fp_sources::SourceKind::Plex)
        else {
            return;
        };
        f.plex.generation = generation;
        f.plex.state = LinkState::Connecting;
        self.jobs.spawn("plex-connect", move || {
            Job::PlexConnected(
                generation,
                Box::new(
                    fp_sources::plex::PlexSource::new(&config)
                        .and_then(|s| s.probe())
                        .map_err(|e| crate::errors::source(&e)),
                ),
            )
        });
    }

    fn plex_form(&mut self, generation: u64) -> Option<&mut ui::SourceForm> {
        self.ui
            .sources
            .form
            .as_mut()
            .filter(|f| f.kind == fp_sources::SourceKind::Plex && f.plex.generation == generation)
    }

    pub(super) fn plex_initiated(&mut self, generation: u64, result: Result<PlexPin, String>) {
        let Some(f) = self.plex_form(generation) else {
            return;
        };
        if f.plex.manual || !matches!(f.plex.state, LinkState::Requesting) {
            return;
        }
        f.plex.state = match result {
            Ok(pin) => LinkState::Waiting {
                pin,
                polled: Instant::now() - Duration::from_secs(2),
                polling: false,
            },
            Err(e) => LinkState::Failed(e),
        };
        self.panels[MAIN].request_repaint();
    }

    pub(super) fn plex_polled(&mut self, generation: u64, result: Result<tasks::PlexLink, String>) {
        let Some(f) = self.plex_form(generation) else {
            return;
        };
        let LinkState::Waiting { pin, .. } = &f.plex.state else {
            return;
        };
        if f.plex.manual {
            return;
        }
        if pin.expired() {
            f.plex.state = LinkState::Failed(tr!("plex-link-expired").into());
            self.panels[MAIN].request_repaint();
            return;
        }
        match result {
            Ok(Some((credentials, servers, users))) => {
                f.plex.home = PlexHome::new(credentials.clone(), users);
                f.plex.state = LinkState::Servers {
                    credentials,
                    servers,
                }
            }
            Ok(None) => {
                if let LinkState::Waiting { polling, .. } = &mut f.plex.state {
                    *polling = false;
                }
            }
            Err(e) => f.plex.state = LinkState::Failed(e),
        }
        self.panels[MAIN].request_repaint();
    }

    /// Lists the servers of Plex Home member `user`, signed in as them.
    pub(super) fn plex_home_user(&mut self, user: usize, pin: String) {
        let Some(f) = self.ui.sources.form.as_mut() else {
            return;
        };
        let generation = f.plex.generation;
        let Some(home) = f.plex.home.as_mut() else {
            return;
        };
        let Some(member) = home.users.get(user).cloned() else {
            return;
        };
        home.switching = true;
        let account = home.account.clone();
        self.jobs.spawn("plex-home", move || {
            let api = PlexAuthClient::new();
            let result = switch(&api, &account, &member, &pin);
            Job::PlexHomeSwitched(generation, user, Box::new(result))
        });
    }

    pub(super) fn plex_home_switched(
        &mut self,
        generation: u64,
        user: usize,
        result: tasks::PlexSwitch,
    ) {
        let Some(f) = self.plex_form(generation) else {
            return;
        };
        if !matches!(f.plex.state, LinkState::Servers { .. }) {
            return;
        }
        let Some(home) = f.plex.home.as_mut() else {
            return;
        };
        home.switching = false;
        match result {
            Ok((credentials, servers)) => {
                home.chosen = Some(user);
                home.asking = None;
                home.wrong = false;
                f.plex.state = LinkState::Servers {
                    credentials,
                    servers,
                };
            }
            Err((_, true)) => {
                home.wrong = true;
                if let Some((_, pin)) = home.asking.as_mut() {
                    pin.clear();
                }
            }
            Err((e, false)) => self.ui.toast(e),
        }
        self.panels[MAIN].request_repaint();
    }

    pub(super) fn plex_connected(
        &mut self,
        generation: u64,
        result: Result<fp_sources::PlexConfig, String>,
    ) {
        let Some(f) = self.plex_form(generation) else {
            return;
        };
        if !matches!(f.plex.state, LinkState::Connecting) {
            return;
        }
        match result {
            Ok(cfg) => {
                f.address = cfg.url.clone();
                if f.name.trim().is_empty() {
                    f.name = cfg.name.clone();
                }
                f.plex.selected = Some(cfg);
                f.plex.state = LinkState::Connected;
            }
            Err(e) => f.plex.state = LinkState::Failed(e),
        }
        self.panels[MAIN].request_repaint();
    }
}

/// Plex Home member `member`'s sign-in, from the account's, and their
/// servers; what went wrong, and whether that was the PIN.
fn switch(
    api: &PlexAuthClient,
    account: &PlexCredentials,
    member: &PlexHomeUser,
    pin: &str,
) -> tasks::PlexSwitch {
    let credentials = if member.own {
        Ok(account.clone())
    } else {
        api.switch_home_user(account, &member.id, pin)
    };
    credentials
        .and_then(|c| api.resources(&c).map(|servers| (c, servers)))
        .map_err(|e| {
            let pin = matches!(e, fp_sources::Error::Auth(_)) && member.protected && !member.own;
            (crate::errors::source(&e), pin)
        })
}
