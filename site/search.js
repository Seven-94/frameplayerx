// Searches the guide in the reader's own browser. The site's build lists every
// section's text (tools/crash-relay/guide.mjs), fetched once the box is used.
const box = document.querySelector(".guide-search");
const input = box.querySelector("input");
const panel = box.querySelector(".search-results");
const status = panel.querySelector("p");
const list = panel.querySelector("ol");

const MOST = 20;
// Left out unless there is nothing else, so that a question finds something.
const FILLERS = new Set("a an and are can do does for how i in is it my of on or the to what when where why with".split(" "));
// Said differently in the guides.
const SPELLINGS = {
  color: "colour", colors: "colour", center: "centre", gray: "grey", favourite: "favorite", favourites: "favorite",
  movie: "film", movies: "film", film: "movie", films: "movie", wifi: "wi-fi", gpu: "graphics",
};

let loading;
const load = () => loading ??= fetch(box.dataset.index).then((reply) => {
  if (!reply.ok) throw new Error(`search list: ${reply.status}`);
  return reply.json();
});

const escaped = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

// The words of `query`, each as a pattern that also takes its other forms.
function patterns(query) {
  const all = query.toLowerCase().replaceAll("’", "'").split(/[\s,;?!"“”]+/).filter(Boolean);
  const telling = all.filter((word) => !FILLERS.has(word));
  return (telling.length ? telling : all).map((word) => {
    const stem = word.replace(/(?:ings?|ed|es|s)$/, "");
    const forms = [word, SPELLINGS[word], stem.length > 3 && stem].filter(Boolean).map(escaped);
    return `(?:${forms.join("|")})`;
  });
}

// The sections that have every word, or else the most of them. Best first: in a
// heading before in the text, at the start of a word before inside one.
function search(sections, query) {
  const words = patterns(query).map((word) => ({
    start: new RegExp(`(?<![\\p{L}\\p{N}])${word}`, "iu"),
    inside: new RegExp(word, "iu"),
  }));
  const phrase = query.trim().toLowerCase();
  const scored = sections.map((section) => {
    const worth = words.map(({ start, inside }) => start.test(section.title) ? 20
      : inside.test(section.title) ? 8
      : start.test(section.chapter) ? 5
      : start.test(section.text) ? 3
      : inside.test(section.text) ? 1
      : 0);
    const score = worth.reduce((sum, one) => sum + one, section.title.toLowerCase().includes(phrase) ? 30 : 0);
    return { section, score, has: worth.filter(Boolean).length };
  });
  const most = Math.max(...scored.map((one) => one.has));
  const found = most ? scored.filter((one) => one.has === most).sort((a, b) => b.score - a.score) : [];
  return { found: found.map((one) => one.section), every: most === words.length };
}

// Adds `text` to `parent`, with what `pattern` finds in it marked.
function mark(parent, text, pattern) {
  let from = 0;
  for (const match of text.matchAll(pattern)) {
    const marked = document.createElement("mark");
    marked.textContent = match[0];
    parent.append(text.slice(from, match.index), marked);
    from = match.index + match[0].length;
  }
  parent.append(text.slice(from));
}

// About two lines of `text` around the first match.
function excerpt(text, pattern) {
  const at = Math.max(0, text.search(pattern));
  let from = at < 50 ? 0 : text.indexOf(" ", at - 50) + 1;
  if (from > at) from = at;
  let to = from + 150;
  if (to < text.length) to = Math.max(text.lastIndexOf(" ", to), at + 1);
  return `${from ? "… " : ""}${text.slice(from, to)}${to < text.length ? " …" : ""}`;
}

function show({ found, every }, query) {
  const pattern = new RegExp(`(?<![\\p{L}\\p{N}])(?:${patterns(query).join("|")})`, "giu");
  status.textContent = !found.length ? `Nothing found for “${query.trim()}”`
    : !every ? "No section has all of that. The closest:"
    : found.length > MOST ? `The best ${MOST} of ${found.length} sections`
    : `${found.length} ${found.length === 1 ? "section" : "sections"}`;
  list.replaceChildren(...found.slice(0, MOST).map((section) => {
    const link = document.createElement("a");
    link.href = section.url;
    const title = document.createElement("strong");
    mark(title, section.title, pattern);
    link.append(title);
    if (section.chapter) {
      const chapter = document.createElement("small");
      chapter.textContent = section.chapter;
      link.append(" ", chapter);
    }
    const text = document.createElement("span");
    mark(text, excerpt(section.text, new RegExp(pattern, "iu")), pattern);
    link.append(text);
    const item = document.createElement("li");
    item.append(link);
    return item;
  }));
  panel.scrollTop = 0;
}

async function update() {
  if (!input.value.trim()) {
    panel.hidden = true;
    return;
  }
  try {
    const sections = await load();
    // As it is now: more may have been typed while the list loaded.
    if (!input.value.trim()) return;
    show(search(sections, input.value), input.value);
  } catch {
    loading = undefined;
    status.textContent = "The search didn't load. Check your connection and try again.";
    list.replaceChildren();
  }
  panel.hidden = false;
}

input.addEventListener("focus", () => {
  load().catch(() => { loading = undefined; });
  update();
});
input.addEventListener("input", update);

box.addEventListener("keydown", (event) => {
  const links = [...list.querySelectorAll("a")];
  const at = links.indexOf(document.activeElement);
  if (event.key === "Escape") {
    input.focus();
    panel.hidden = true;
  } else if (panel.hidden) {
    return;
  } else if (event.key === "ArrowDown") {
    links[Math.min(at + 1, links.length - 1)]?.focus();
  } else if (event.key === "ArrowUp" && at >= 0) {
    (links[at - 1] ?? input).focus();
  } else if (event.key === "Enter" && at < 0) {
    links[0]?.click();
  } else {
    return;
  }
  event.preventDefault();
});
// A result on the page that is already open leaves it open.
list.addEventListener("click", () => { panel.hidden = true; });
box.addEventListener("focusout", (event) => {
  if (!box.contains(event.relatedTarget)) panel.hidden = true;
});
