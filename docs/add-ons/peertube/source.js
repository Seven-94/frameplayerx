// The videos of a PeerTube server (joinpeertube.org), browsed as a media server
// is: a list for each channel.

const PAGE = 30;
const CHANNELS = 15;

// Whatever page of it was typed in.
const server = settings.server.match(/^https?:\/\/[^/]+/)[0];

async function ask(path, fields = {}) {
  const query = Object.entries(fields).map(([name, value]) => `${name}=${encodeURIComponent(value)}`);
  const url = `${server}/api/v1/${path}?${query.join("&")}`;
  const kept = cache.get(url);
  if (kept) return kept;
  const reply = await fetch(url);
  if (!reply.ok) throw new Error(t("answered", { status: reply.status }));
  const answer = await reply.json();
  cache.set(url, answer);
  return answer;
}

const shown = (video) => ({
  id: video.uuid,
  title: video.name,
  year: (video.originallyPublishedAt ?? video.publishedAt).slice(0, 4),
  length: video.duration,
  picture: server + video.previewPath,
});

// ---- What the app asks for --------------------------------------------------

async function check() {
  const { serverVersion } = await ask("config").catch(() => ({}));
  if (!serverVersion) throw new Error(t("not-peertube"));
}

async function lists() {
  // Those that added something last: a server can have hundreds.
  const newest = await ask("videos", { sort: "-publishedAt", isLocal: true, count: 100 });
  const channels = new Map(newest.data.map(({ channel }) => [channel.name, channel.displayName]));
  return [
    { id: "-publishedAt", title: t("newest") },
    { id: "-views", title: t("most-watched") },
    ...[...channels].slice(0, CHANNELS).map(([id, title]) => ({ id: `@${id}`, title, search: true })),
  ].map((list) => ({ ...list, kind: "video" }));
}

async function items({ list, search, from }) {
  const start = from ?? 0;
  const page = { start, count: PAGE };
  const { data, total } = list.startsWith("@")
    ? await ask(`video-channels/${list.slice(1)}/videos`, { ...page, sort: "-publishedAt", search: search ?? "" })
    : await ask("videos", { ...page, sort: list, isLocal: true });
  return { items: data.map(shown), next: start + PAGE < total ? start + PAGE : null };
}

async function search(text) {
  const { data } = await ask("search/videos", { search: text, count: 50 });
  return data.map(shown);
}

async function item(id) {
  const video = await ask(`videos/${id}`);
  return {
    ...shown(video),
    plot: video.description,
    date: video.publishedAt,
    studios: [video.channel.displayName],
    // One without a category says "Unknown".
    genres: video.category.id ? [video.category.label] : [],
  };
}

// The files a video can be played from: one for each size, whole or for HLS.
// Some servers have the sound of the latter apart, and then only the stream
// plays with sound.
async function files(id) {
  const { files, streamingPlaylists } = await ask(`videos/${id}`);
  const forHls = streamingPlaylists.flatMap((stream) => stream.files).filter((file) => file.hasAudio !== false);
  const found = (files.length ? files : forHls).filter((file) => file.hasVideo !== false);
  if (!found.length) return streamingPlaylists.map((stream) => ({ id: "stream", title: "HLS", url: stream.playlistUrl }));
  return found
    .sort((a, b) => b.resolution.id - a.resolution.id)
    .map((file) => ({
      id: String(file.id),
      title: file.resolution.label,
      height: file.resolution.id,
      size: file.size,
      url: file.fileUrl,
    }));
}

const versions = files;

async function play(id, version) {
  const file = (await files(id)).find((f) => f.id === version);
  if (!file) return null;
  const captions = await ask(`videos/${id}/captions`);
  return {
    url: file.url,
    size: file.size,
    subtitles: captions.data.map((c) => ({
      url: server + c.captionPath,
      name: c.language.label,
      language: c.language.id,
    })),
  };
}
