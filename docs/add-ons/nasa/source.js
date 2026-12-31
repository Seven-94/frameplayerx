// The videos of images.nasa.gov, in a folder for each of a few topics.

const TOPICS = ["Moon", "Mars", "Earth", "Sun", "Space station", "Spacewalk", "Rocket launch", "Hubble", "Aircraft"];

async function ask(path) {
  const reply = await fetch(`https://images-api.nasa.gov/${path}`);
  if (!reply.ok) throw new Error(`NASA's library answered ${reply.status}`);
  return (await reply.json()).collection.items;
}

async function search(text) {
  const found = await ask(`search?media_type=video&page_size=100&q=${encodeURIComponent(text)}`);
  return found.map(({ data: [video], links = [] }) => ({
    id: video.nasa_id,
    title: video.title,
    date: video.date_created,
    picture: (links.find((l) => l.href.endsWith("~medium.jpg")) ?? links[0])?.href,
  }));
}

const list = (folder) =>
  folder === null ? TOPICS.map((topic) => ({ id: topic, title: topic, folder: true })) : search(folder);

async function play(id) {
  const files = (await ask(`asset/${encodeURIComponent(id)}`)).map((file) => file.href.replace("http:", "https:"));
  const ending = (...ends) => ends.map((end) => files.find((file) => file.endsWith(end))).find(Boolean);
  // The original can be many times as large, and looks much the same.
  const url = ending("~large.mp4", "~orig.mp4", ".mp4");
  const subtitles = ending(".srt", ".vtt");
  return url ? { url, subtitles: subtitles ? [{ url: subtitles, name: "English", language: "en" }] : [] } : null;
}
