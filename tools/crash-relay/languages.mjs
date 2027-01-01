// The website's languages. Each translation is a gettext file in site/i18n/,
// keyed by the English text, so a text whose English has changed shows in
// English until it is translated again.
import { readFile, readdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { Lexer } from "marked";

export const SITE = "https://frameplayerx.org.uk";

// In the app's order and by its codes. `dir` is the folder in the address,
// `tag` what browsers and search engines call the language, `short` its name on
// the header's button.
export const LANGUAGES = [
  { code: "en", dir: "", tag: "en", name: "English", short: "EN" },
  { code: "de", dir: "de", tag: "de", name: "Deutsch", short: "DE" },
  { code: "es", dir: "es", tag: "es", name: "Español", short: "ES" },
  { code: "fr", dir: "fr", tag: "fr", name: "Français", short: "FR" },
  { code: "pl", dir: "pl", tag: "pl", name: "Polski", short: "PL" },
  { code: "ja", dir: "ja", tag: "ja", name: "日本語", short: "JA" },
  { code: "zh-CN", dir: "zh-cn", tag: "zh-Hans", name: "简体中文", short: "简中" },
  { code: "zh-TW", dir: "zh-tw", tag: "zh-Hant", name: "繁體中文", short: "繁中" },
];

const TRANSLATED = new Set(["", "404", "changelog", "code-signing", "credits", "features", "guide", "install", "privacy"]);

// Whether the page at `path` is there in every language.
const isTranslated = (path) => TRANSLATED.has(path) || path.startsWith("guide/");

// Only in English.
const isDeveloperGuide = (path) => path.split("/")[0] === "developers";

// Where the page at `path` is in `language`, from the site's root.
export const address = (language, path) => `/${[language.dir, path].filter(Boolean).join("/")}`;

const oneLine = (text) => text.replace(/\s+/g, " ").trim();

// Every language with its translations. `t(text, where)` translates a text and
// notes that the site uses it; one without a translation stays English.
export async function readLanguages(root) {
  const app = await readAppLabels(root, "en");
  return Promise.all(LANGUAGES.map(async (language) => {
    const used = new Map();
    if (language.code === "en") return { ...language, t: (text) => oneLine(text) };
    const file = join(root, "site", "i18n", `${language.code}.po`);
    const entries = parsePo(await readFile(file, "utf8").catch((error) => {
      if (error.code !== "ENOENT") throw error;
      return "";
    }));
    const t = (text, where) => {
      const id = oneLine(text);
      if (!used.has(id)) used.set(id, new Set());
      if (where) used.get(id).add(where);
      const entry = entries.get(id);
      return entry?.text && !entry.fuzzy ? entry.text : id;
    };
    return { ...language, t, file, entries, used, labels: { en: app, own: await readAppLabels(root, language.code) } };
  }));
}

// What is left to do in a language: texts with no translation, ones that name
// something in the app by another name than the app's, and ones whose links,
// code or placeholders aren't those of the English.
export function problems({ entries, used, labels }) {
  const plain = (text) => text.replaceAll("\u00a0", " ").toLowerCase();
  const missing = [];
  const misnamed = [];
  const altered = [];
  for (const id of used.keys()) {
    const entry = entries.get(id);
    if (!entry?.text || entry.fuzzy) {
      missing.push(id);
      continue;
    }
    if (fixedParts(id) !== fixedParts(entry.text)) altered.push(id);
    const plainText = plain(entry.text);
    for (const label of namesIn(id)) {
      const names = (labels.en.byText.get(label) ?? []).map((one) => labels.own.byId.get(one)).filter(Boolean);
      if (names.length && !names.some((name) => plainText.includes(plain(name)))) {
        misnamed.push({ id, label, names: [...new Set(names)] });
      }
    }
  }
  return { missing, misnamed, altered };
}

// What a translation has to leave as it is, in any order.
function fixedParts(text) {
  return (text.match(/\]\([^)]*\)|`[^`]*`|<[^>]+>|\{\w+\}/g) ?? []).sort().join("\n");
}

// Settings of Windows and SteamVR in the guides, which have their own words.
const NOT_THE_APPS = new Set(["Settings › Apps › Installed apps", "Settings › Video"]);

// The bold texts of `text`, and the steps of paths such as Settings › Updates.
function namesIn(text) {
  const bold = [...text.matchAll(/\*\*(.+?)\*\*|<strong>(.+?)<\/strong>/g)].map((match) => match[1] ?? match[2])
    .filter((one) => !NOT_THE_APPS.has(one));
  return new Set(bold.flatMap((one) => one.split(" › ")).map((one) => one.trim()));
}

async function readAppLabels(root, code) {
  const source = await readFile(join(root, "crates", "frameplayerx", "i18n", code, "frameplayerx.ftl"), "utf8");
  const byId = new Map([...source.matchAll(/^([a-z][\w-]*) = (.+?)\r?$/gm)].map((match) => [match[1], match[2]]));
  const byText = new Map();
  for (const [id, text] of byId) byText.set(text, [...(byText.get(text) ?? []), id]);
  return { byId, byText };
}

// Rewrites a language's file with the texts the site uses now, in the site's
// order. Translations of texts it no longer uses are dropped.
export async function updateTranslations({ code, file, entries, used }) {
  const header = entries.get("") ?? {
    comments: [`# The FramePlayerX website, ${code}. Drafted by AI (Claude), corrections welcome.`],
    text: `Project-Id-Version: FramePlayerX website\nLanguage: ${code}\nMIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\n`,
  };
  const quoted = (text) => `"${text.replace(/[\\"]/g, "\\$&").replaceAll("\n", "\\n")}"`;
  const lines = [...header.comments, 'msgid ""', 'msgstr ""', ...header.text.split(/(?<=\n)/).map(quoted)];
  for (const [id, where] of used) {
    const entry = entries.get(id);
    lines.push("", ...(entry?.comments ?? []), ...[...where].map((one) => `#: ${one}`));
    if (entry?.fuzzy) lines.push("#, fuzzy");
    lines.push(`msgid ${quoted(id)}`, `msgstr ${quoted(entry?.text ?? "")}`);
  }
  await writeFile(file, `${lines.join("\n")}\n`);
}

// A gettext file's entries by their English text. The header's is "".
function parsePo(source) {
  const entries = new Map();
  for (const block of source.replaceAll("\r\n", "\n").split(/\n{2,}/)) {
    const entry = { comments: [], fuzzy: false, id: "", text: "" };
    let field = null;
    for (const line of block.split("\n")) {
      if (line.startsWith("#~")) continue;
      if (line.startsWith("#,")) entry.fuzzy = line.includes("fuzzy");
      else if (/^#( |$)/.test(line)) entry.comments.push(line);
      if (line.startsWith("#")) continue;
      const [, name, quoted] = line.match(/^(msgid|msgstr)? ?(".*")$/) ?? [];
      if (!quoted) {
        if (line.trim()) throw new Error(`site/i18n: can't read this line: ${line}`);
        continue;
      }
      if (name) field = name === "msgid" ? "id" : "text";
      entry[field] += JSON.parse(quoted);
    }
    if (field) entries.set(entry.id, entry);
  }
  return entries;
}

// Tags that are part of a sentence. Any other ends the text before it.
const INLINE = new Set(["a", "b", "br", "code", "em", "noscript", "small", "span", "strong", "time", "wbr"]);
// Elements left as they are, with what is in them.
const AS_IS = /<(svg|script|style|pre)\b[\s\S]*?<\/\1>|<(\w+)\b[^>]*\btranslate="no"[^>]*>[\s\S]*?<\/\2>/;
const PIECES = new RegExp(`${AS_IS.source}|<!--[\\s\\S]*?-->|<[^>]+>|[^<]+`, "g");
const SHOWN_ATTRIBUTES = /(?<= )(alt|aria-label|placeholder|title|data-say-[a-z]+)="([^"]+)"/g;

// Translates a page: its texts, one block at a time with the links and bold in
// it, and the attributes that readers see or hear.
export function translateHtml(html, t, where) {
  let output = "";
  let run = [];
  const attributes = (tag) => {
    if (/^<meta (name="description"|property="og:(title|description|image:alt)")/.test(tag)) {
      return tag.replace(/content="([^"]+)"/, (_, text) => `content="${t(text, where)}"`);
    }
    return tag.replace(SHOWN_ATTRIBUTES, (_, name, text) => `${name}="${t(text, where)}"`);
  };
  const flush = () => {
    output += translateRun(run, (text) => t(text, where), attributes);
    run = [];
  };
  for (const [piece] of html.matchAll(PIECES)) {
    const name = piece.match(/^<\/?([a-z][\w-]*)/i)?.[1].toLowerCase();
    // Links and notes on lines of their own are texts of their own.
    if ((/^\s*\n\s*$/.test(piece)) || (piece.startsWith("<!--") && !run.length)) {
      flush();
      output += piece;
      continue;
    }
    if (!name || (INLINE.has(name) && !/\btranslate="no"/.test(piece))) {
      run.push(piece);
      continue;
    }
    flush();
    output += AS_IS.test(piece) ? piece : attributes(piece);
  }
  flush();
  return output;
}

function translateRun(run, t, attributes) {
  const isTag = (piece) => /^<[/a-z]/i.test(piece);
  let before = "";
  let after = "";
  let pieces = [...run];
  // Spaces, and tags around the whole text or without their other half here,
  // aren't part of the text.
  while (pieces.length) {
    const first = pieces[0];
    const last = pieces.at(-1);
    if (!first.trim()) before += pieces.shift();
    else if (!last.trim()) after = pieces.pop() + after;
    else if (first.startsWith("</")) before += pieces.shift();
    else if (isTag(first) && !/^<(br|wbr)\b/.test(first)) {
      const close = closing(pieces);
      if (close === -1) before += attributes(pieces.shift());
      else if (close !== pieces.length - 1) break;
      else if (first.startsWith("<code")) return before + pieces.join("") + after;
      else {
        before += attributes(pieces.shift());
        after = pieces.pop() + after;
      }
    } else if (last.startsWith("</") && !closesInside(pieces)) after = pieces.pop() + after;
    else break;
  }
  const inner = pieces.join("");
  if (!pieces.some((piece) => !piece.startsWith("<") && /\p{L}/u.test(piece))) return before + inner + after;
  const [, lead, , trail] = inner.match(/^(\s*)([\s\S]*?)(\s*)$/);
  return before + lead + t(inner) + trail + after;
}

// Where the tag that `pieces` starts with is closed, or -1.
function closing(pieces) {
  const name = pieces[0].match(/^<([a-z]+)/i)[1];
  let depth = 0;
  for (const [index, piece] of pieces.entries()) {
    if (new RegExp(`^<${name}\\b`).test(piece)) depth += 1;
    else if (piece.startsWith(`</${name}`) && --depth === 0) return index;
  }
  return -1;
}

// Whether the closing tag that `pieces` ends with was opened in them.
function closesInside(pieces) {
  const name = pieces.at(-1).match(/^<\/([a-z]+)/i)[1];
  const count = (start) => pieces.filter((piece) => new RegExp(`^${start}${name}\\b`).test(piece)).length;
  return count("<") >= count("</");
}

// Translates Markdown blocks in place: headings, paragraphs, list items, table
// cells and the comments in commands.
export function translateTokens(tokens, t, where) {
  for (const token of tokens) {
    if (token.type === "list") {
      for (const item of token.items) translateTokens(item.tokens, t, where);
    } else if (token.type === "table") {
      for (const cell of [token.header, ...token.rows].flat()) translateInline(cell, t, where);
    } else if (token.type === "code") {
      token.text = token.text.replace(/(?<= # ).+$/gm, (comment) => t(comment, where));
    } else if (["heading", "paragraph", "text"].includes(token.type)) {
      translateInline(token, t, where);
    }
  }
}

function translateInline(token, t, where) {
  // The buttons are pictures of English text, so other languages get a link.
  const button = token.text.match(/^\s*<a href="([^"]+)"><img [^>]*alt="([^"]+)"[^>]*><\/a>\s*$/);
  if (button) {
    token.text = `<a class="btn btn-primary" href="${button[1]}">${t(button[2], where)}</a>`;
  } else {
    if (!/\p{L}/u.test(token.text.replace(/`[^`]*`/g, ""))) return;
    token.text = t(token.text, where);
  }
  token.tokens = Lexer.lexInline(token.text);
}

// Each language's own words for "Read this page in English", by its code.
const OFFER = "Read this page in English";
export const readOffers = (languages) =>
  new Map(languages.map(({ code, t }) => [code, t(OFFER, "site/language.js")]));

// The last step for every page: its language and addresses, its links to other
// pages, and the menu of languages. A page only in English isn't offered in
// others, and its menu of languages leads to their home pages.
export function localize(html, language, path, offers) {
  const here = isTranslated(path) && path !== "404";
  const at = (one) => address(one, here ? path : "");
  const alternates = LANGUAGES.map((one) => `  <link rel="alternate" hreflang="${one.tag}" href="${SITE}${at(one)}">\n`);
  alternates.push(`  <link rel="alternate" hreflang="x-default" href="${SITE}${at(LANGUAGES[0])}">\n`);
  const page = html
    .replace('<html lang="en">', `<html lang="${language.tag}">`)
    .replace(/(<link rel="canonical" href=")[^"]*(">\n)/, (_, start, end) =>
      `${start}${SITE}${address(language, path)}${end}${here ? alternates.join("") : ""}`)
    .replace(/(<meta property="og:url" content=")[^"]*/, (_, start) => `${start}${SITE}${address(language, path)}`)
    .replace(/<a\b[^>]*>/g, (tag) => tag.replace(/ href="\/([^"#]*)(#[^"]*)?"/, (whole, to, hash = "") => {
      if (isTranslated(to)) return ` href="${address(language, to)}${hash}"`;
      return isDeveloperGuide(to) && language.code !== "en" ? `${whole} hreflang="en"` : whole;
    }));
  const links = LANGUAGES.map((one) =>
    `<li><a href="${at(one)}" lang="${one.tag}" hreflang="${one.tag}"${one.code === language.code ? ' aria-current="true"' : ""}>${one.name}</a></li>`);
  const offered = LANGUAGES.filter((one) => here && one.code !== language.code).map((one) =>
    `<a href="${at(one)}" lang="${one.tag}" hreflang="${one.tag}">${offers.get(one.code)}</a>`);
  return page
    .replace("<!-- language -->", () => language.short)
    .replace("<!-- languages -->", () => links.join("\n            "))
    .replace("<!-- offers -->", () => offered.join(""));
}
