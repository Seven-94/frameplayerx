//! A video that an app converts as it sends it. Every request makes such an
//! app start a conversion, so one is read on and on, and only a skip asks
//! again.

use crate::http::HttpClient;
use crate::urlutil::redact;
use fp_core::ByteSource;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::Mutex;

/// How far back a request can be read again.
const KEPT: usize = 16 << 20;
/// How much of the start is kept: a skip in an MPEG-TS looks there first. Of a
/// Matroska file only what comes before its first cluster is, as no two
/// conversions have the same clusters.
const START: usize = 1 << 20;
const MATROSKA: [u8; 4] = [0x1a, 0x45, 0xdf, 0xa3];
const CLUSTER: [u8; 4] = [0x1f, 0x43, 0xb6, 0x75];
/// A gap up to this is read through: a new conversion takes longer to start.
const GAP: u64 = 2 << 20;
/// Some apps give every few seconds the same room and fill what is left with
/// zeros, which players skip. A gap of those up to this is read through.
const FILLER: u64 = 16 << 20;
/// FFmpeg looks at a file's end for its length and comes back, so the request
/// it left is kept for it.
const REQUESTS: usize = 2;
/// How often in a row a request that brings nothing is made again.
const TRIES: u32 = 3;

pub(crate) struct Converted {
    client: HttpClient,
    url: String,
    size: u64,
    read: Mutex<Reading>,
}

struct Reading {
    start: Vec<u8>,
    /// No more of the start is to be kept.
    start_kept: bool,
    /// The one read last comes last.
    requests: Vec<Request>,
}

struct Request {
    /// None until it is made, once it has broken off, and at the end.
    body: Option<Box<dyn Read + Send>>,
    pos: u64,
    /// What came before `pos`.
    kept: VecDeque<u8>,
}

impl Request {
    fn at(pos: u64, body: Option<Box<dyn Read + Send>>) -> Request {
        Request {
            body,
            pos,
            kept: VecDeque::new(),
        }
    }

    fn reaches(&self, offset: u64) -> bool {
        (self.pos - self.kept.len() as u64..=self.pos + GAP).contains(&offset)
    }
}

impl Converted {
    /// The video of `size` bytes at `url`, whose first request's answer is
    /// `body`.
    pub(crate) fn new(
        client: &HttpClient,
        url: &str,
        size: u64,
        body: Box<dyn Read + Send>,
    ) -> Converted {
        Converted {
            client: client.clone(),
            url: url.to_owned(),
            size,
            read: Mutex::new(Reading {
                start: Vec::new(),
                start_kept: false,
                requests: vec![Request::at(0, Some(body))],
            }),
        }
    }

    /// Reads what `request` brings next, asking again from there if it breaks
    /// off.
    fn next(&self, request: &mut Request, buf: &mut [u8]) -> io::Result<usize> {
        let mut tries = 0;
        loop {
            let body = match &mut request.body {
                Some(body) => body,
                none => none.insert(self.client.get_part(&self.url, request.pos, None)?.0),
            };
            let end = match body.read(buf) {
                Ok(0) => io::ErrorKind::UnexpectedEof.into(),
                Ok(n) => {
                    request.pos += n as u64;
                    request.kept.extend(&buf[..n]);
                    let over = request.kept.len().saturating_sub(KEPT);
                    request.kept.drain(..over);
                    if request.pos >= self.size {
                        request.body = None;
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => e,
            };
            request.body = None;
            tries += 1;
            if tries >= TRIES {
                return Err(end);
            }
            log::debug!("{}: broke off, asking again: {end}", redact(&self.url));
        }
    }

    /// Reads `request` on while it brings zeros, and says whether it then
    /// reaches `offset`.
    fn pass_filler(&self, request: &mut Request, offset: u64) -> bool {
        if request.body.is_none() || !(request.pos..=request.pos + FILLER).contains(&offset) {
            return false;
        }
        let mut buf = [0; 32 << 10];
        while !request.reaches(offset) {
            match self.next(request, &mut buf) {
                Ok(n) if buf[..n].iter().all(|b| *b == 0) => {}
                _ => return false,
            }
        }
        true
    }
}

impl ByteSource for Converted {
    fn size(&self) -> Option<u64> {
        Some(self.size)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let left = usize::try_from(self.size.saturating_sub(offset)).unwrap_or(usize::MAX);
        let want = buf.len().min(left);
        let buf = &mut buf[..want];
        if buf.is_empty() {
            return Ok(0);
        }
        let mut read = self
            .read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Reading {
            start,
            start_kept,
            requests,
        } = &mut *read;
        let at = usize::try_from(offset).unwrap_or(usize::MAX);
        if let Some(known) = start.get(at..).filter(|k| !k.is_empty()) {
            let n = buf.len().min(known.len());
            buf[..n].copy_from_slice(&known[..n]);
            return Ok(n);
        }
        let mut found = requests.iter().rposition(|r| r.reaches(offset));
        if found.is_none()
            && let Some(last) = requests.last_mut()
            && self.pass_filler(last, offset)
        {
            found = Some(requests.len() - 1);
        }
        let request = match found {
            Some(i) => requests.remove(i),
            None => {
                if requests.len() >= REQUESTS {
                    requests.remove(0);
                }
                Request::at(offset, None)
            }
        };
        requests.push(request);
        let request = requests.last_mut().expect("just added");
        let mut gap = [0; 32 << 10];
        while request.pos < offset {
            let n = gap.len().min((offset - request.pos) as usize);
            self.next(request, &mut gap[..n])?;
        }
        if offset == request.pos {
            let n = self.next(request, buf)?;
            if at == start.len() && !*start_kept {
                start.extend_from_slice(&buf[..n]);
                let new = at.saturating_sub(CLUSTER.len() - 1);
                if start.starts_with(&MATROSKA)
                    && let Some(i) = start[new..].windows(4).position(|id| id == CLUSTER)
                {
                    start.truncate(new + i);
                    *start_kept = true;
                }
                *start_kept |= start.len() >= START;
            }
            return Ok(n);
        }
        let from = request.kept.len() - (request.pos - offset) as usize;
        let n = buf.len().min(request.kept.len() - from);
        for (b, k) in buf.iter_mut().zip(request.kept.range(from..)) {
            *b = *k;
        }
        Ok(n)
    }

    fn describe(&self) -> String {
        redact(&self.url)
    }

    fn remote(&self) -> bool {
        true
    }

    fn one_reader(&self) -> bool {
        true
    }
}
