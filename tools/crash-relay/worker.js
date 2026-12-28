// The relay FramePlayerX sends a crash report or diagnostics to when a user
// chooses to. It files each as an issue in a private GitHub repository, so
// the token that can do that stays here instead of in the app, and answers
// with the issue's number. Set up as docs/DEVELOPMENT.md (Crash reports)
// describes; the secret GITHUB_TOKEN may only write issues of REPO. Once a day
// it deletes the reports older than KEPT_DAYS, as the privacy page promises.
//
// It also keeps the release list update checks read (/updates/releases) and
// the README badge's total downloads (/updates/downloads-badge), and leads to
// the newest setup program for Windows PCs (/download/windows).

const MAX_BODY = 96 * 1024;
// GitHub takes issue bodies up to 65536 characters.
const MAX_TEXT = 60000;
// A report too long keeps its start, where the versions and what went
// wrong are, and its end, where the latest of the log is.
const KEEP_START = 8000;
const KINDS = ["crash", "diagnostics"];
// How each kind's issue starts, which is also how old ones are found.
const OPENINGS = {
  crash: "Sent from FramePlayerX after a crash.",
  diagnostics: "Diagnostics sent from FramePlayerX.",
};
// How long a report is kept. The website's privacy page says so too.
const KEPT_DAYS = 90;
// Cloudflare's free plan allows a run 50 requests; the next day's takes the rest.
const MAX_DELETED = 40;

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (request.method === "GET" && url.pathname === "/updates/releases") {
      return releases(request, env, ctx);
    }
    if (request.method === "GET" && url.pathname === "/updates/downloads-badge") {
      return downloadsBadge(request, env, ctx);
    }
    if (request.method === "GET" && url.pathname === "/download/windows") {
      return windowsSetup(request, env, ctx);
    }
    if (request.method !== "POST" || url.pathname !== "/report") {
      return new Response("Not found", { status: 404 });
    }
    // The address only counts reports here; it is not kept.
    if (env.LIMITER) {
      const key = request.headers.get("cf-connecting-ip") ?? "unknown";
      const { success } = await env.LIMITER.limit({ key });
      if (!success) {
        return new Response("Too many reports", { status: 429 });
      }
    }
    const raw = await request.text();
    if (raw.length > MAX_BODY) {
      return new Response("Too large", { status: 413 });
    }
    let report;
    try {
      report = JSON.parse(raw);
    } catch {
      return new Response("Not JSON", { status: 400 });
    }
    // Copies released before diagnostics send no kind.
    const { app, kind = "crash", version, summary, text } = report ?? {};
    if (
      app !== "frameplayerx" ||
      !KINDS.includes(kind) ||
      ![version, summary, text].every((v) => typeof v === "string")
    ) {
      return new Response("Not a FramePlayerX report", { status: 400 });
    }
    const kept =
      text.length > MAX_TEXT
        ? text.slice(0, KEEP_START) + "\n…\n" + text.slice(-(MAX_TEXT - KEEP_START))
        : text;
    // A fence longer than any run of backticks in the report.
    const longest = Math.max(0, ...(kept.match(/`+/g) ?? []).map((run) => run.length));
    const fence = "`".repeat(Math.max(3, longest + 1));
    const diagnostics = kind === "diagnostics";
    const issue = {
      title: `${version.slice(0, 40)}${diagnostics ? " diagnostics" : ""}: ${summary.slice(0, 200)}`,
      body: `${OPENINGS[kind]}\n\n${fence}text\n${kept}\n${fence}\n`,
    };
    const reply = await fetch(`https://api.github.com/repos/${env.REPO}/issues`, {
      method: "POST",
      headers: {
        Accept: "application/vnd.github+json",
        Authorization: `Bearer ${env.GITHUB_TOKEN}`,
        "User-Agent": "frameplayerx-crash-relay",
        "X-GitHub-Api-Version": "2022-11-28",
      },
      body: JSON.stringify(issue),
    });
    if (!reply.ok) {
      console.error(`GitHub answered ${reply.status}: ${await reply.text()}`);
      return new Response("Could not file the report", { status: 502 });
    }
    const { number } = await reply.json();
    return Response.json({ number }, { status: 201 });
  },

  async scheduled(event, env) {
    await deleteOldReports(env, event.scheduledTime);
  },
};

// Deletes REPO's reports sent more than KEPT_DAYS before `now`, oldest first,
// and leaves issues that aren't reports. Only GitHub's GraphQL API can delete.
async function deleteOldReports(env, now) {
  const github = async (query, variables) => {
    const reply = await fetch("https://api.github.com/graphql", {
      method: "POST",
      headers: {
        Authorization: `Bearer ${env.GITHUB_TOKEN}`,
        "User-Agent": "frameplayerx-crash-relay",
      },
      body: JSON.stringify({ query, variables }),
    });
    if (!reply.ok) throw new Error(`GitHub answered ${reply.status}`);
    const { data, errors } = await reply.json();
    if (errors?.length) throw new Error(errors[0].message);
    return data;
  };
  const [owner, name] = env.REPO.split("/");
  const { repository } = await github(
    `query ($owner: String!, $name: String!) {
      repository(owner: $owner, name: $name) {
        issues(first: 100, orderBy: { field: CREATED_AT, direction: ASC }) {
          nodes { id createdAt body }
        }
      }
    }`,
    { owner, name },
  );
  const before = now - KEPT_DAYS * 86400 * 1000;
  const old = repository.issues.nodes.filter(
    ({ createdAt, body }) =>
      Date.parse(createdAt) < before &&
      Object.values(OPENINGS).some((opening) => body.startsWith(opening)),
  );
  for (const { id } of old.slice(0, MAX_DELETED)) {
    await github(
      `mutation ($id: ID!) { deleteIssue(input: { issueId: $id }) { clientMutationId } }`,
      { id },
    );
  }
}

// How long a copy of the release list is kept: each of Cloudflare's data
// centres asks GitHub for it at most this often, however many players
// check.
const RELEASES_TTL = 300;
const DOWNLOADS_TTL = 1800;
const DOWNLOADS_STALE_TTL = 7 * 86400;
// Well inside Shields.io's 3.5 s endpoint timeout.
const BADGE_TIMEOUT_MS = 2200;
const MAX_RELEASE_PAGES = 20;
const PACKAGE = /^(frameplayerx-.+-(aarch64|windows|linux)\.zip|FramePlayerX-(PC-)?Setup(-.+)?\.exe)$/;
const WINDOWS_SETUP = /^FramePlayerX-PC-Setup-.+\.exe$/;
// Used only when a cold edge has nothing cached yet and GitHub is unreachable
// or over limit, so the README badge never shows "inaccessible".
let lastDownloads = 6811;

// Cloudflare's addresses are shared, so without a token GitHub's 60/hour IP
// limit is soon spent. Any fine-grained GitHub token can read public
// repositories at 5,000/hour, so GITHUB_TOKEN backs up RELEASES_TOKEN; if a
// token is ever rejected, retry once without it.
async function githubFetch(url, env, signal) {
  const base = {
    Accept: "application/vnd.github+json",
    "User-Agent": "frameplayerx-website",
    "X-GitHub-Api-Version": "2022-11-28",
  };
  const token = env.RELEASES_TOKEN || env.GITHUB_TOKEN;
  if (!token) {
    return fetch(url, { headers: base, signal });
  }
  const reply = await fetch(url, {
    headers: { ...base, Authorization: `Bearer ${token}` },
    signal,
  });
  if (
    (reply.status === 401 || reply.status === 403) &&
    reply.headers.get("x-ratelimit-remaining") !== "0"
  ) {
    return fetch(url, { headers: base, signal });
  }
  return reply;
}

// GitHub's list of RELEASES_REPO's recent releases, cut to what the update
// check reads (fp-updater's RELEASES_URL), so that players don't spend
// their network's 60 requests an hour to GitHub. Its answers are trusted
// no further than GitHub's: each release's manifest is signature-checked.
async function releases(request, env, ctx) {
  const key = new Request(new URL("/updates/releases", request.url));
  const kept = await caches.default.match(key);
  if (kept) {
    return kept;
  }
  const reply = await githubFetch(
    `https://api.github.com/repos/${env.RELEASES_REPO}/releases?per_page=10`,
    env,
  );
  if (!reply.ok) {
    return new Response(`GitHub answered ${reply.status}`, { status: 502 });
  }
  const list = (await reply.json()).map((r) => ({
    tag_name: r.tag_name,
    draft: r.draft,
    prerelease: r.prerelease,
    assets: (r.assets ?? []).map((a) => ({
      name: a.name,
      browser_download_url: a.browser_download_url,
    })),
  }));
  const response = Response.json(list, {
    headers: { "Cache-Control": `public, max-age=${RELEASES_TTL}` },
  });
  ctx.waitUntil(caches.default.put(key, response.clone()));
  return response;
}

function compactCount(n) {
  if (n < 1000) return String(n);
  if (n < 10_000) return `${(n / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  if (n < 1_000_000) return `${Math.round(n / 1000)}k`;
  return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
}

function badgeResponse(count, ttl) {
  return Response.json(
    {
      schemaVersion: 1,
      label: "downloads",
      message: compactCount(count),
      color: "#E8604C",
    },
    { headers: { "Cache-Control": `public, max-age=${ttl}` } },
  );
}

async function fetchDownloadTotal(env, signal) {
  let total = 0;
  for (let start = 1; start <= MAX_RELEASE_PAGES; start += 2) {
    const pages = [start];
    if (start + 1 <= MAX_RELEASE_PAGES) pages.push(start + 1);
    const replies = await Promise.all(
      pages.map((page) =>
        githubFetch(
          `https://api.github.com/repos/${env.RELEASES_REPO}/releases?per_page=100&page=${page}`,
          env,
          signal,
        ),
      ),
    );
    let done = false;
    for (const reply of replies) {
      if (!reply.ok) {
        throw new Error(`GitHub answered ${reply.status}`);
      }
      const list = await reply.json();
      for (const r of list) {
        if (r.draft) continue;
        for (const a of r.assets ?? []) {
          if (PACKAGE.test(a.name)) {
            total += a.download_count ?? 0;
          }
        }
      }
      if (list.length < 100) done = true;
    }
    if (done) break;
  }
  return total;
}

async function storeDownloads(key, count) {
  await caches.default.put(
    key,
    Response.json(
      { count, fetchedAt: Date.now() },
      { headers: { "Cache-Control": `public, max-age=${DOWNLOADS_STALE_TTL}` } },
    ),
  );
}

async function refreshDownloads(key, env) {
  try {
    const count = await fetchDownloadTotal(env);
    lastDownloads = count;
    await storeDownloads(key, count);
  } catch (error) {
    console.error(`Could not refresh download total: ${error.message}`);
  }
}

// The latest stable release's setup program for Windows PCs, for links that
// stay the same while its name has the version. Leads to the release's page
// when it can't be found.
async function windowsSetup(request, env, ctx) {
  const key = new Request(new URL("/download/windows", request.url));
  const kept = await caches.default.match(key);
  if (kept) {
    return kept;
  }
  let setup;
  try {
    const reply = await githubFetch(
      `https://api.github.com/repos/${env.RELEASES_REPO}/releases/latest`,
      env,
      AbortSignal.timeout(5000),
    );
    const assets = reply.ok ? (await reply.json()).assets : [];
    setup = assets.find((a) => WINDOWS_SETUP.test(a.name))?.browser_download_url;
  } catch (error) {
    console.error(`Could not look up the setup program: ${error.message}`);
  }
  if (!setup) {
    return Response.redirect(`https://github.com/${env.RELEASES_REPO}/releases/latest`, 302);
  }
  const response = new Response(null, {
    status: 302,
    headers: { Location: setup, "Cache-Control": `public, max-age=${RELEASES_TTL}` },
  });
  ctx.waitUntil(caches.default.put(key, response.clone()));
  return response;
}

// Every install and in-app update downloads one zip, the headset's or a PC's,
// or Windows' setup program, whereas manifest.json(.sig) is fetched on every
// update check. Sum only those across all pages of published releases for the
// README's Shields badge.
async function downloadsBadge(request, env, ctx) {
  const key = new Request(new URL("/updates/downloads-count", request.url));
  const kept = await caches.default.match(key);
  if (kept) {
    const { count, fetchedAt } = await kept.json();
    if (typeof count === "number") {
      lastDownloads = Math.max(lastDownloads, count);
      if (Date.now() - (fetchedAt ?? 0) >= DOWNLOADS_TTL * 1000) {
        ctx.waitUntil(refreshDownloads(key, env));
      }
      return badgeResponse(count, DOWNLOADS_TTL);
    }
  }
  try {
    const count = await fetchDownloadTotal(env, AbortSignal.timeout(BADGE_TIMEOUT_MS));
    lastDownloads = count;
    ctx.waitUntil(storeDownloads(key, count));
    return badgeResponse(count, DOWNLOADS_TTL);
  } catch {
    ctx.waitUntil(refreshDownloads(key, env));
    return badgeResponse(lastDownloads, RELEASES_TTL);
  }
}
