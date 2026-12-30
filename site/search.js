// Searches the guide in the reader's own browser. The site's build lists every
// section's text (tools/crash-relay/guide.mjs), fetched once the box is used.
const box = document.querySelector(".guide-search");
const input = box.querySelector("input");
const panel = box.querySelector(".search-results");
const status = panel.querySelector("p");
const list = panel.querySelector("ol");

const MOST = 20;
const language = document.documentElement.lang;
// Written without spaces between the words.
const UNSPACED = /^(ja|zh)/.test(language);
// Left out unless there is nothing else, so that a question finds something.
const FILLERS = new Set({
  en: "a an and are can do does for how i in is it my of on or the to what when where why with",
  de: "auf das dem den der des die ein eine einen einer für ich im in ist kann man mein mit oder und von wann warum was wie wo zu zum zur",
  es: "a al como con cuando cómo cuándo de del donde dónde el en es la las lo los mi o para por puedo que qué se un una y",
  fr: "à au aux avec ce comment dans de des du en est et je la le les mon ou où par pour pourquoi puis quand que quoi sur un une",
  pl: "a co czy dla do i jak jest kiedy lub mogę można mój na o od się w we z ze za",
  ja: "が から する た て で です と な に の は へ ます まで も や を 何 方法",
  "zh-Hans": "吗 和 在 如何 怎么 怎样 我 是 的 能 可以 什么 为什么 与 或",
  "zh-Hant": "嗎 和 在 如何 怎麼 怎樣 我 是 的 能 可以 什麼 為什麼 與 或",
}[language].split(" "));
// Said differently in the English guides.
const SPELLINGS = language === "en" ? {
  color: "colour", colors: "colour", center: "centre", gray: "grey", favourite: "favorite", favourites: "favorite",
  movie: "film", movies: "film", film: "movie", films: "movie", wifi: "wi-fi", gpu: "graphics",
} : {};
// Found with or without their accents.
const ACCENTS = ["aàáâäą", "cçć", "eèéêëę", "iìíîï", "lł", "nñń", "oòóôöó", "sś", "uùúûü", "zźż"];
// What comes before a word: in a language without spaces, anything.
const START = UNSPACED ? "" : "(?<![\\p{L}\\p{N}])";

let loading;
const load = () => loading ??= fetch(box.dataset.index).then((reply) => {
  if (!reply.ok) throw new Error(`search list: ${reply.status}`);
  return reply.json();
});

const escaped = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
  .replace(/\p{L}/gu, (letter) => {
    const forms = ACCENTS.find((one) => one.includes(letter));
    return forms ? `[${forms}]` : letter;
  });

function split(query) {
  const parts = query.split(/[\s,;?!"“”„«»、。，；？！「」]+/).filter(Boolean);
  if (!UNSPACED || !Intl.Segmenter) return parts;
  const words = new Intl.Segmenter(language, { granularity: "word" });
  return parts.flatMap((part) => [...words.segment(part)].filter((one) => one.isWordLike).map((one) => one.segment));
}

// `word` without its ending, to find its other forms.
function stemOf(word) {
  if (language === "en") return word.replace(/(?:ings?|ed|es|s)$/, "");
  if (UNSPACED) return word;
  return word.length > 5 ? word.slice(0, word.length > 7 ? -2 : -1) : word;
}

// The words of `query`, each as a pattern that also takes its other forms.
function patterns(query) {
  const all = split(query.toLowerCase().replaceAll("’", "'"));
  const telling = all.filter((word) => !FILLERS.has(word));
  return (telling.length ? telling : all).map((word) => {
    const stem = stemOf(word);
    const forms = [word, SPELLINGS[word], stem.length > 3 && stem].filter(Boolean).map(escaped);
    return `(?:${forms.join("|")})`;
  });
}

// The sections that have every word, or else the most of them. Best first: in a
// heading before in the text, at the start of a word before inside one.
function search(sections, query) {
  const words = patterns(query).map((word) => ({
    start: new RegExp(`${START}${word}`, "iu"),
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
  let from = at < 50 ? 0 : UNSPACED ? at - 20 : text.indexOf(" ", at - 50) + 1;
  if (from > at) from = at;
  let to = from + (UNSPACED ? 80 : 150);
  if (to < text.length && !UNSPACED) to = Math.max(text.lastIndexOf(" ", to), at + 1);
  return `${from ? "… " : ""}${text.slice(from, to)}${to < text.length ? " …" : ""}`;
}

function show({ found, every }, query) {
  const pattern = new RegExp(`${START}(?:${patterns(query).join("|")})`, "giu");
  const say = box.dataset;
  status.textContent = !found.length ? say.sayNothing.replace("{query}", () => query.trim())
    : !every ? say.sayPartly
    : found.length > MOST ? say.sayBest.replace("{shown}", MOST).replace("{count}", found.length)
    : found.length === 1 ? say.sayOne
    : say.saySeveral.replace("{count}", found.length);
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
    status.textContent = box.dataset.sayFailed;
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
