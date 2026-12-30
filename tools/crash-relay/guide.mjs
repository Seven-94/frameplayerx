// Renders the guides in docs/ as pages of the website: /guide lists the user
// guide's sections, and each "## " section becomes /guide/<its anchor>; the
// same for the developer guide under /developers. Anchors are the ones GitHub
// makes, so links written for GitHub still land; links to other files in the
// repository go to GitHub. The README's credits become /credits. All but the
// developer guide are there in every language, with the English anchors, so
// that a link works in all of them.
import { cp, mkdir, readFile, writeFile } from "node:fs/promises";
import { join, posix } from "node:path";
import { Lexer, Marked } from "marked";
import { SITE, address, translateTokens } from "./languages.mjs";

export const REPO = "https://github.com/remotesojourner/frameplayerx";
const FRAME_CONTROL = "frame-control://install?manifest=" + encodeURIComponent(`${REPO}/releases/latest/download/frameplayerx.json`);

const GUIDES = [
  { file: "docs/USER-GUIDE.md", path: "guide", title: "User guide", suffix: "FramePlayerX user guide" },
  { file: "docs/DEVELOPMENT.md", path: "developers", title: "Developer guide", suffix: "FramePlayerX developer guide" },
];

export async function buildGuides({ root, output, layout: { header, footer }, language, write }) {
  const english = language.code === "en";
  // All are read first, as they link to each other's sections.
  const guides = [];
  for (const guide of GUIDES) {
    const source = (await readFile(join(root, guide.file), "utf8")).replaceAll("\r\n", "\n");
    const translate = (tokens) => {
      if (!english && guide.path === "guide") translateTokens(tokens, language.t, guide.file);
    };
    guides.push({ ...guide, ...outline(source, translate) });
  }
  const t = (text) => language.t(text, "tools/crash-relay/guide.mjs");
  for (const guide of english ? guides : guides.filter((one) => one.path === "guide")) {
    await writeGuide(guide, guides, { root, output, nav: header(guide.path), footer, language, write, t });
  }
  await writeCredits({ root, nav: header("credits"), footer, language, write, t });
}

// The README's "## Credits" section as a page of its own.
async function writeCredits({ root, nav, footer, language, write, t }) {
  const source = (await readFile(join(root, "README.md"), "utf8")).replaceAll("\r\n", "\n");
  const { tokens, sections } = outline(source);
  const section = sections.find((one) => one.slug === "credits");
  if (!section) throw new Error("README.md has no Credits section");
  const marked = new Marked({
    renderer: {
      heading({ tokens: inline, depth, slug: id }) {
        return `<h${depth - 1} id="${id}">${this.parser.parseInline(inline)}</h${depth - 1}>\n`;
      },
      link({ href, tokens: inline }) {
        const text = this.parser.parseInline(inline);
        const outside = /^[a-z][a-z0-9+.-]*:/i.test(href);
        const target = outside ? href : href.startsWith("#") ? `${REPO}${href}` : `${REPO}/blob/main/${href}`;
        return `<a href="${escape(target)}">${text}</a>`;
      },
    },
  });
  if (language.code !== "en") translateTokens(section.tokens, language.t, "README.md");
  const shown = section.tokens.filter((token) => token.type !== "hr");
  const html = marked.Parser.parse(Object.assign(shown, { links: tokens.links }), marked.defaults);
  const main = `    <div class="wrap credits">
      <article class="prose">
${html}      </article>
    </div>
`;
  const description = summary(section.tokens);
  await write("credits", page({ title: `${t("Credits")} · FramePlayerX`, description, path: "credits", nav, footer, main, t }));
}

// A guide's sections, and which section's page each heading is on. The anchors
// are made before `translate` gets the blocks.
function outline(source, translate = () => {}) {
  const tokens = Lexer.lex(source);
  const seen = new Map();
  const intro = [];
  const sections = [];
  for (const token of tokens) if (token.type === "heading") token.slug = slug(plain(token.tokens), seen);
  translate(tokens);
  for (const token of tokens) {
    if (token.type === "heading" && token.depth === 2) {
      sections.push({ title: plain(token.tokens), slug: token.slug, tokens: [token], subs: [] });
    } else if (sections.length) {
      const section = sections.at(-1);
      section.tokens.push(token);
      if (token.type === "heading" && token.depth === 3) {
        section.subs.push({ title: plain(token.tokens), slug: token.slug });
      }
    } else {
      intro.push(token);
    }
  }
  const pageOf = new Map();
  for (const section of sections) {
    for (const token of section.tokens) if (token.type === "heading") pageOf.set(token.slug, section.slug);
  }
  return { tokens, intro, sections, pageOf };
}

async function writeGuide(guide, guides, { root, output, nav, footer, language, write, t }) {
  const { tokens, intro, sections } = guide;
  const assets = new Set();
  let current = null;
  const rewrite = (target) => {
    const section = (to, id) => {
      const page = to.pageOf.get(id);
      if (!page) {
        console.warn(`${guide.file} links to #${id} in ${to.file}, which no heading makes`);
        return `/${to.path}`;
      }
      if (to === guide && page === current) return `#${id}`;
      return page === id ? `/${to.path}/${page}` : `/${to.path}/${page}#${id}`;
    };
    if (target.startsWith("#")) return section(guide, target.slice(1));
    // GitHub drops links that open apps, so the guide sends GitHub readers to
    // /frame-control; on the site the button can open Frame Control itself.
    if (target === `${SITE}/frame-control`) return FRAME_CONTROL;
    if (/^[a-z][a-z0-9+.-]*:/i.test(target)) {
      // A link to this site becomes a path on it, judged by its whole origin
      // so a look-alike host (frameplayerx.org.uk.example.com) stays as it is.
      const url = URL.canParse(target) ? new URL(target) : null;
      return url?.origin === SITE ? url.pathname + url.search + url.hash : target;
    }
    // A path in the repository, relative to docs/.
    const [path, hash = ""] = target.split(/(?=#)/);
    const file = posix.normalize(posix.join("docs", path));
    if (file.startsWith("assets/")) {
      assets.add(file);
      return `/${file}`;
    }
    const other = guides.find((one) => one.file === file);
    if (other) return hash ? section(other, hash.slice(1)) : `/${other.path}`;
    return `${REPO}/blob/main/${file}${hash}`;
  };

  const marked = new Marked({
    renderer: {
      heading({ tokens: inline, depth, slug: id }) {
        // Each section is its own page, so "## " is the page's title.
        const level = Math.max(1, depth - 1);
        const text = this.parser.parseInline(inline);
        if (level === 1) return `<h1 id="${id}">${text}</h1>\n`;
        return `<h${level} id="${id}">${text} <a class="anchor" href="#${id}" aria-label="${escape(t("Link to this part"))}">#</a></h${level}>\n`;
      },
      link({ href, title, tokens: inline }) {
        const text = this.parser.parseInline(inline);
        const titled = title ? ` title="${escape(title)}"` : "";
        return `<a href="${escape(rewrite(href))}"${titled}>${text}</a>`;
      },
      // Raw HTML in the guide is already escaped; only its paths change.
      html({ text }) {
        return text.replace(/\b(src|href)="([^"]*)"/g, (_, name, value) => `${name}="${rewrite(value)}"`);
      },
    },
  });
  const render = (list) => {
    const html = marked.Parser.parse(Object.assign([...list], { links: tokens.links }), marked.defaults);
    return html.replace(/<table>/g, '<div class="table-wrap"><table>').replace(/<\/table>/g, "</table></div>");
  };

  for (const [index, section] of sections.entries()) {
    current = section.slug;
    const main = `    <div class="wrap guide">
${sidebar(guide, section, language, t)}
      <article class="prose">
${render(section.tokens)}
${pager(guide, sections[index - 1], sections[index + 1], t)}
      </article>
    </div>
`;
    const html = page({
      title: `${section.title} · ${t(guide.suffix)}`,
      description: summary(section.tokens),
      path: `${guide.path}/${section.slug}`,
      nav,
      footer,
      main,
      script: "/search.js",
      t,
    });
    await write(`${guide.path}/${section.slug}`, html);
  }

  current = null;
  const contents = sections.map((section) => {
    const subs = section.subs.length
      ? `<ul>${section.subs.map((sub) => `<li><a href="/${guide.path}/${section.slug}#${sub.slug}">${escape(sub.title)}</a></li>`).join("")}</ul>`
      : "";
    return `          <li><a class="toc-title" href="/${guide.path}/${section.slug}">${escape(section.title)}</a>${subs}</li>`;
  });
  const main = `    <div class="wrap guide">
${sidebar(guide, null, language, t)}
      <article class="prose">
        <h1>${escape(t(guide.title))}</h1>
${render(intro.filter((token) => token.type === "paragraph"))}
        <ol class="guide-contents">
${contents.join("\n")}
        </ol>
      </article>
    </div>
`;
  const description = summary(intro);
  const title = `${t(guide.title)} · FramePlayerX`;
  await write(guide.path, page({ title, description, path: guide.path, nav, footer, main, script: "/search.js", t }));
  await writeFile(join(output, address(language, `${guide.path}/search.json`)), JSON.stringify(searchList(guide, language)));

  for (const file of assets) {
    await mkdir(join(output, posix.dirname(file)), { recursive: true });
    await cp(join(root, file), join(output, file));
  }
}

// What site/search.js looks through: each heading, with the text under it.
function searchList({ path, sections }, language) {
  const list = [];
  for (const section of sections) {
    for (const token of section.tokens) {
      if (token.type === "heading") {
        const top = token.depth === 2;
        const url = `${address(language, `${path}/${section.slug}`)}${top ? "" : `#${token.slug}`}`;
        list.push({ title: plain(token.tokens), chapter: top ? "" : section.title, url, text: [] });
      } else {
        list.at(-1).text.push(words(token));
      }
    }
  }
  return list.map((one) => ({ ...one, text: one.text.join(" ").replace(/\s+/g, " ").trim() }));
}

// The text of a block, without its Markdown or HTML.
function words(token) {
  if (token.type === "html" || token.type === "space") return "";
  if (token.type === "list") return token.items.map(words).join(" ");
  if (token.type === "table") {
    return [token.header, ...token.rows].map((row) => row.map(words).filter(Boolean).join(" · ")).join(" ");
  }
  if (token.type === "list_item" || token.type === "blockquote") return token.tokens.map(words).join(" ");
  return token.tokens ? plain(token.tokens.filter((one) => one.type !== "html")) : token.text ?? "";
}

function sidebar(guide, current, language, t) {
  const say = (text) => escape(t(text));
  const items = guide.sections.map((section) => {
    const here = section === current;
    const subs = here && section.subs.length
      ? `<ol>${section.subs.map((sub) => `<li><a href="#${sub.slug}">${escape(sub.title)}</a></li>`).join("")}</ol>`
      : "";
    return `            <li><a href="/${guide.path}/${section.slug}"${here ? ' aria-current="page"' : ""}>${escape(section.title)}</a>${subs}</li>`;
  });
  return `      <div class="guide-side">
        <div class="guide-search" role="search" data-index="${address(language, `${guide.path}/search.json`)}"
          data-say-nothing="${say("Nothing found for “{query}”")}"
          data-say-partly="${say("No section has all of that. The closest:")}"
          data-say-best="${say("The best {shown} of {count} sections")}"
          data-say-one="${say("1 section")}"
          data-say-several="${say("{count} sections")}"
          data-say-failed="${say("The search didn't load. Check your connection and try again.")}">
          <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="9" cy="9" r="5.5"/><path d="M13 13l4 4"/></svg>
          <input type="search" placeholder="${say("Search the guide")}" aria-label="${say(`Search the ${guide.title.toLowerCase()}`)}" autocomplete="off" spellcheck="false">
          <div class="search-results" tabindex="-1" hidden>
            <p role="status"></p>
            <ol></ol>
          </div>
        </div>
        <nav class="guide-nav" aria-label="${say(guide.title)}">
          <a class="guide-home" href="/${guide.path}"${current ? "" : ' aria-current="page"'}>${say(guide.title)}</a>
          <ol>
${items.join("\n")}
          </ol>
        </nav>
      </div>`;
}

function pager(guide, previous, next, t) {
  const link = (section, rel) => section
    ? `<a class="${rel}" href="/${guide.path}/${section.slug}" rel="${rel}"><small>${escape(rel === "prev" ? t("Previous") : t("Next"))}</small>${escape(section.title)}</a>`
    : "<span></span>";
  return `        <nav class="pager" aria-label="${escape(t("Previous and next"))}">
          ${link(previous, "prev")}
          ${link(next, "next")}
        </nav>`;
}

export function page({ title, description, path, nav, footer, main, script, t }) {
  return `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>${escape(title)}</title>
  <meta name="description" content="${escape(description)}">
  <meta name="theme-color" content="#0a0c16">
  <link rel="canonical" href="${SITE}/${path}">
  <link rel="icon" href="/assets/logo.svg" type="image/svg+xml">
  <meta property="og:type" content="article">
  <meta property="og:site_name" content="FramePlayerX">
  <meta property="og:title" content="${escape(title)}">
  <meta property="og:description" content="${escape(description)}">
  <meta property="og:url" content="${SITE}/${path}">
  <meta property="og:image" content="${SITE}/media/og.jpg">
  <meta name="twitter:card" content="summary_large_image">
  <link rel="preload" href="/fonts/Inter-Regular.ttf" as="font" type="font/ttf" crossorigin>
  <link rel="preload" href="/fonts/Inter-Bold.ttf" as="font" type="font/ttf" crossorigin>
  <link rel="stylesheet" href="/site.css">${script ? `\n  <script src="${script}" defer></script>` : ""}
</head>
<body>
  <a class="skip-link" href="#main">${escape(t("Skip to content"))}</a>

${nav}
  <main id="main">
${main}  </main>

${footer}</body>
</html>
`;
}

// The text of inline tokens, without their Markdown.
function plain(tokens) {
  return tokens
    .map((token) => (token.tokens ? plain(token.tokens) : token.type === "br" ? " " : token.text ?? ""))
    .join("")
    .replace(/&(amp|lt|gt|quot|#39);/g, (_, name) => ({ amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'" })[name]);
}

// GitHub's anchor for a heading, numbered when the same text comes again.
function slug(text, seen) {
  const base = text.toLowerCase().replace(/[^\p{L}\p{M}\p{N}\p{Pc} -]/gu, "").replace(/ /g, "-");
  const count = seen.get(base) ?? 0;
  seen.set(base, count + 1);
  return count ? `${base}-${count}` : base;
}

// The first paragraph's text, or the first list item's when a section opens
// with a list, cut at a word to fit a description.
function summary(tokens, limit = 155) {
  const first = tokens.find((token) => token.type === "paragraph" || token.type === "list");
  const inline = first?.type === "list" ? first.items[0].tokens : first?.tokens ?? [];
  const text = plain(inline).replace(/\s+/g, " ").trim().replace(/:$/, ".").replace(/：$/, "。");
  if (text.length <= limit) return text;
  // Japanese and Chinese have no spaces between words.
  const space = text.lastIndexOf(" ", limit - 1);
  return text.slice(0, space > limit / 2 ? space : limit - 1).replace(/[,;:、，；：]$/, "") + "…";
}

export function escape(text) {
  return String(text).replace(/[&<>"]/g, (char) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[char]);
}
