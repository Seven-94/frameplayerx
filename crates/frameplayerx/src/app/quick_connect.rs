//! Signing in to Jellyfin with a code (Quick Connect). An answer for a form
//! that has moved on (cancelled, closed, asked again) is dropped.

use super::{App, Job, MAIN};
use crate::ui::QuickConnect;
use std::time::Instant;

impl App {
    pub(super) fn quick_connect_initiate(&mut self, address: String, insecure_tls: bool) {
        let seq = self.ui.sources.next_seq();
        self.quick_connect_request = seq;
        self.jobs.spawn("quick_connect_initiate", move || {
            let addr = fp_sources::urlutil::with_http_scheme(&address);
            Job::QuickConnectInitiated(
                seq,
                fp_sources::quick_connect_initiate_url(&addr, insecure_tls).map_err(|e| {
                    log::warn!("Quick Connect: {e}");
                    crate::errors::source(&e)
                }),
            )
        });
    }

    pub(super) fn quick_connect_poll(
        &mut self,
        address: String,
        secret: String,
        insecure_tls: bool,
    ) {
        self.jobs.spawn("quick_connect_poll", move || {
            let addr = fp_sources::urlutil::with_http_scheme(&address);
            let r = fp_sources::quick_connect_poll_url(&addr, &secret, insecure_tls);
            Job::QuickConnectPolled(secret, r)
        });
    }

    pub(super) fn quick_connect_code(
        &mut self,
        seq: u64,
        r: Result<fp_sources::QuickConnectState, String>,
    ) {
        let Some(f) = self.ui.sources.form.as_mut() else {
            return;
        };
        if f.quick_connect != QuickConnect::Requesting || seq != self.quick_connect_request {
            return;
        }
        f.quick_connect = match r {
            Ok(qc) => QuickConnect::Waiting {
                code: qc.code,
                secret: qc.secret,
                polled: Instant::now(),
            },
            Err(e) => QuickConnect::Failed(e),
        };
        self.panels[MAIN].request_repaint();
    }

    pub(super) fn quick_connect_answer(
        &mut self,
        secret: &str,
        r: fp_sources::Result<Option<(String, String)>>,
    ) {
        let (token, user_id) = match r {
            Ok(Some(t)) => t,
            Ok(None) => return,
            // Asked again shortly; a code that expired stays up until
            // cancelled.
            Err(e) => {
                log::warn!("Quick Connect poll error: {e}");
                return;
            }
        };
        let Some(f) = self.ui.sources.form.as_mut() else {
            return;
        };
        if !matches!(&f.quick_connect, QuickConnect::Waiting { secret: s, .. } if s == secret) {
            return;
        }
        f.quick_connect = QuickConnect::Authorized {
            token,
            user_id: Some(user_id),
        };
        self.ui.toast(tr!("quick-connect-authorized-toast"));
        self.panels[MAIN].request_repaint();
    }
}
