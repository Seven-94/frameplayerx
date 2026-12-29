//! Opening a video, step by step: the video as its source has it, what the
//! library knows of it, the files beside it, what its server offers, then the
//! player.

mod detect;
mod files;
mod server;
mod start;
#[cfg(test)]
mod tests;
mod video;

pub(crate) use server::picked_source_subtitles;

use super::request::{OpenRequest, title_from_name};
use super::subtitles::Pick;
use super::trickplay;
use super::watch::Reports;
use super::{
    Backdrop, BackdropSearch, Beginning, CLOSE_WAIT, PendingWatch, Playback, SecondReader,
    hardware_holders, has_hardware_decoder, markers, read_subtitle_file, slow_decode_notice,
    wait_closed,
};
use crate::services::{OpenError, Opener};
use crate::settings::Settings;
use detect::detect_format;
use files::{Files, load_scripts};
use fp_core::format::{DetectedFormat, Evidence, Projection};
use fp_core::source::{Entry, EntryKind, ServerView};
use fp_core::view::ViewSettings;
use fp_haptics::{Axis, Script};
use fp_library::{Library, MediaId, MediaRecord};
use fp_media::thumb::PicturesOf;
use fp_media::{DiscPick, MediaInfo};
use server::Server;
use start::{Start, Started};
use std::time::Instant;
use video::{Known, Video};

/// The result of opening on a background thread.
pub struct Opened {
    pub playback: Playback,
    pub scripts: Vec<(Axis, Script)>,
    /// Where the video was before its file was renamed, moved or replaced
    /// ([`crate::services::follow`]).
    pub were: Vec<String>,
}

/// What opening any video goes by.
#[derive(Clone, Copy)]
struct Context<'a> {
    opener: &'a Opener,
    library: &'a Library,
    settings: &'a Settings,
    reports: &'a Reports,
}

/// Opens media; blocking (network probing), so run it on a job thread. A
/// video whose file is gone opens from where that is now, if it is found.
pub fn open(
    req: OpenRequest,
    opener: &Opener,
    library: &Library,
    settings: &Settings,
    reports: &Reports,
) -> Result<Opened, OpenError> {
    let cx = Context {
        opener,
        library,
        settings,
        reports,
    };
    let asked = req.clone();
    open_at(req, None, cx).or_else(|e| {
        let Some((was, entry)) = e
            .gone()
            .then(|| crate::services::follow::find(opener, library, &asked))
            .flatten()
        else {
            return Err(e);
        };
        log::info!("gone from where it was: opening {}", entry.location);
        let now = OpenRequest {
            location: entry.location.clone(),
            entry: Some(entry),
            // The other file's tracks.
            source_audio: None,
            source_subtitle: None,
            ..asked
        };
        open_at(now, Some(was), cx)
    })
}

/// Opens `req` where it says. `was`: the video asked for, whose file is gone
/// and which `req` was found to be.
fn open_at(mut req: OpenRequest, was: Option<MediaId>, cx: Context) -> Result<Opened, OpenError> {
    req.source_id = req.bound_source_id()?;
    let video = Video::find(&req, cx)?;
    let known = Known::find(&req, &video, was, cx);
    // The previous video's decoder must be released first (see
    // App::open_request); a close stuck on the network is not waited out.
    if !wait_closed(CLOSE_WAIT) {
        log::warn!("previous video still closing; opening anyway");
    }
    let files = Files::find(&req, &video, known.record.as_ref(), cx);
    let server = video
        .server()
        .map(|source| Server::ask(source, &video, &known.picked, &mut req));
    let started = Start {
        req: &req,
        video: &video,
        known: &known,
        files: &files,
        server: server.as_ref(),
        cx,
    }
    .player()?;
    // Only for this open: the request is cloned for later ones (a Loop
    // restart, Up next), which start playing.
    if std::mem::take(&mut req.paused) {
        started.player.pause();
    }
    Ok(playing(req, video, known, files, server, started, cx))
}

/// The video as the app plays it, now that its player is open.
fn playing(
    req: OpenRequest,
    video: Video,
    known: Known,
    files: Files,
    server: Option<Server>,
    started: Started,
    cx: Context,
) -> Opened {
    let Context {
        opener,
        library,
        settings,
        reports,
    } = cx;
    let Video {
        name,
        label,
        location,
        source,
        entry,
        download,
    } = video;
    let Known {
        record,
        were,
        picked,
        start_at,
        new,
        main_title: _,
    } = known;
    let Started {
        player,
        pick,
        own_video,
        transcoding,
        file_tracks,
        streams,
        one_reader,
        mut notice,
    } = started;
    let (source_tracks, server_session, targets) = server
        .map(|s| (s.tracks, s.session, s.targets))
        .unwrap_or_default();

    let info = player.info().clone();
    let other_video = info.video != own_video;
    let st = player.stats();
    if settings.hardware_decoding {
        warn_if_software(if req.cast { "cast" } else { &label }, &info, &st);
        if notice.is_none()
            && !st.hardware
            && st.hardware_holders.browser_blocks
            && let Some(v) = info.video_stream()
        {
            notice = Some(slow_decode_notice(
                v,
                true,
                st.hardware_error.as_deref(),
                &st.hardware_holders,
            ));
        }
    }
    let (resolved, detected) = detect_format(
        &name,
        &info,
        entry.as_ref(),
        record.as_ref(),
        other_video,
        settings,
    );
    // A transcode says less than the file (servers drop its VR metadata), and
    // its length is the server's guess.
    if let Some(r) = record.as_ref().filter(|_| transcoding.is_none()) {
        learn(library, r, &location, &info, detected, other_video);
    }

    let script_source = req
        .source_id
        .clone()
        .or_else(|| record.as_ref().map(|r| r.source_id.clone()))
        .filter(|id| !id.is_empty());
    let scripts = load_scripts(opener, script_source.as_deref(), &files.scripts);
    let duration_ms = (info.duration * 1000.0) as i64;
    let heatmap = scripts
        .iter()
        .find(|(a, _)| *a == Axis::L0)
        .filter(|_| duration_ms > 0)
        .map(|(_, s)| fp_haptics::heatmap_range(s, 0, duration_ms, 240));
    let active_subtitle_file = match pick {
        Pick::File(i) => read_subtitle_file(opener, &files.subtitles[i])
            .ok()
            .map(|file| {
                player.set_external_subtitles(file);
                i
            }),
        _ => None,
    };

    let told = entry.as_ref().map(|e| e.view).unwrap_or_default();
    let (view, find_colour) = record
        .as_ref()
        .and_then(|r| r.view_settings)
        .map(|saved| (saved, false))
        .unwrap_or_else(|| starting_view(settings.new_video_view(), &told));
    let title = record
        .as_ref()
        .map(|r| r.title.clone())
        .filter(|t| !t.is_empty())
        // What the app that casts calls it, rather than what's in the file.
        .or_else(|| entry.as_ref().filter(|_| req.cast).map(|e| e.name.clone()))
        .or_else(|| info.title.clone())
        .or_else(|| entry.as_ref().map(|e| e.name.clone()))
        .unwrap_or_else(|| title_from_name(&name));
    let markers = markers(&info, entry.as_ref(), record.as_ref(), library);
    let record_id = record.as_ref().map(|r| r.id);
    let rating = entry
        .as_ref()
        .and_then(|e| e.rating)
        .or(record.as_ref().map(|r| r.rating))
        .unwrap_or(0);
    // The server's are of the file's own video track.
    let trickplay = source
        .as_ref()
        .zip(entry.as_ref())
        .filter(|_| !other_video)
        .and_then(|(source, video)| trickplay::Preview::new(source.clone(), video));
    let as_entry = entry
        .clone()
        .unwrap_or_else(|| Entry::new(title.clone(), location.clone(), EntryKind::Video));
    // A download's server hears once it answers, if it does.
    let (watch, pending_watch) = match (source, &download) {
        (Some(src), Some(_)) => (None, Some(PendingWatch::ask(src, as_entry))),
        (Some(src), None) => (
            server_session
                .or_else(|| src.watch_session(&as_entry))
                .map(|session| (src, session)),
            None,
        ),
        (None, _) => (None, None),
    };
    let beginning = Beginning {
        // Without it nothing of this play is kept: no history, no resume
        // point.
        history: settings.watch_history && !settings.history_paused,
        watch,
        at: start_at,
    };
    // A stream only sent as it plays can't be read a second time; a transcode's
    // file can.
    let reread = transcoding.is_some() || (player.can_seek() && !one_reader);
    let pictures = |video| PicturesOf {
        disc: DiscPick {
            title: info.disc_title.clone(),
            main: None,
        },
        video,
    };
    let mut backdrop = BackdropSearch::new(
        req.opened_through(),
        location.clone(),
        pictures(info.video.filter(|_| other_video)),
    );
    if !reread {
        backdrop.state = Backdrop::NotFound;
    }
    let film = detected.format.projection == Projection::Flat;
    let untold = detected.evidence > Evidence::Picture || (film && info.hints.may_be_vr180(&name));
    let format_search = (untold && info.video.is_some() && !other_video && reread)
        .then(|| SecondReader::new(req.opened_through(), location.clone(), pictures(None)));
    let playback = Playback {
        player,
        request: OpenRequest {
            // A legacy row retained after a migration collision keeps
            // its own user state across quality changes and reopens.
            location: record.as_ref().map_or(location, |r| r.location.clone()),
            entry,
            transcode: transcoding.as_ref().map(|t| t.id.clone()),
            ..req
        },
        title,
        record_id,
        main_title: (info.disc_titles.iter().find(|t| t.main)).map(|t| t.id.clone()),
        rating,
        session: None,
        beginning: Some(beginning),
        format: resolved.format,
        evidence: resolved.evidence,
        detected,
        settings: view,
        saved_settings: view,
        key_pending: false,
        key_saved_at: Instant::now(),
        backdrop,
        format_search,
        colour_open: find_colour || !view.own_key(),
        lens_spacing: told.lens_spacing,
        settings_dirty: false,
        heatmap,
        markers,
        trickplay,
        subtitle_files: files.subtitles,
        active_subtitle_file,
        managed_subtitles: files.downloaded,
        subtitle_signature: files.signature,
        last_subtitles: None,
        audio_delay_ms: settings.audio_delay_ms,
        picked,
        script_count: scripts.len(),
        last_save: Instant::now(),
        notice,
        after_free_decoder: false,
        free_offer_taken: false,
        decode_check: (Instant::now(), 0, 0, 0),
        damaged_jumps: 0,
        damaged_skipped: 0.0,
        skipping_since: None,
        watch: None,
        pending_watch,
        reports: reports.clone(),
        downloaded: download.is_some(),
        streams,
        one_reader,
        targets,
        transcoding,
        source_tracks,
        file_tracks,
        skips: Default::default(),
        part: Default::default(),
    };
    playback.apply_timing();
    if let Some(new) = new {
        new.keep();
    }
    Opened {
        playback,
        scripts,
        were,
    }
}

/// Saves what only the opened file says of the video.
fn learn(
    library: &Library,
    r: &MediaRecord,
    location: &str,
    info: &MediaInfo,
    detected: DetectedFormat,
    other_video: bool,
) {
    // A server's video is recorded with only a guess at its format until
    // it is probed; what the opened file says shows in the history at once.
    // The library's pictures are of the file's own video track.
    if !other_video
        && detected.evidence != Evidence::Default
        && let Err(e) = library.set_detected(r.id, detected)
    {
        log::warn!("saving the format of {location}: {e}");
    }
    // Probing waits while a video plays, so one opened for the first time
    // from a folder has no length until it closes: the file just opened has
    // one.
    if r.duration.is_none()
        && info.duration > 0.0
        && let Err(e) = library.note_duration(r.id, info.duration)
    {
        log::warn!("saving the length of {location}: {e}");
    }
}

/// The adjustments a video with none saved starts with: `view`, and the
/// chroma key its server asks for (`told`), unless it has its own mask.
/// True when the key's colour is still to be found in the picture.
fn starting_view(mut view: ViewSettings, told: &ServerView) -> (ViewSettings, bool) {
    if !told.chroma_key || told.masked {
        return (view, false);
    }
    view.chroma_key = true;
    view.key_own = Some(true);
    if let Some(c) = told.key_color {
        view.key_color = fp_render::backdrop::pure(c);
    }
    (view, told.key_color.is_none())
}

/// Logs why a video the hardware could decode is decoded in software.
fn warn_if_software(name: &str, info: &MediaInfo, st: &fp_media::Stats) {
    if !st.hardware && info.video_stream().is_some_and(has_hardware_decoder) {
        log::warn!(
            "{name}: no hardware decoder ({}), decoding with {}; {}",
            st.hardware_error
                .as_ref()
                .map_or("not tried".into(), ToString::to_string),
            st.video_decoder,
            hardware_holders()
        );
    }
}
