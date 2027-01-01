// Makes /changelog, the "What's new" page: every stable release and the lines
// the app shows after an upgrade, from crates/frameplayerx/whats-new/, which
// has them in every language. A
// change belongs to the first stable release tag that holds its file, so one
// from a beta is listed under the release it led to, and one not released yet
// isn't listed. The home page links to it with the newest version's number.
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { join, posix } from "node:path";
import { REPO, escape, page } from "./guide.mjs";

const LINES = "crates/frameplayerx/whats-new/";
// Named and ordered as in the app.
const KINDS = [["feat", "Features"], ["fix", "Fixes"], ["perf", "Performance"]];

export function changelogPage(releases, { header, footer }, language) {
  const t = (text) => language.t(text, "tools/crash-relay/changelog.mjs");
  const main = `    <div class="wrap guide">
      <div class="guide-side">
        <nav class="guide-nav" aria-label="${escape(t("Versions"))}">
          <a class="guide-home" href="/changelog">${escape(t("Versions"))}</a>
          <ol>
${releases.map(({ name }) => `            <li><a href="#${name}">${name}</a></li>`).join("\n")}
          </ol>
        </nav>
      </div>
      <article class="prose changelog">
        <h1>${escape(t("What's new"))}</h1>
        <p>${escape(t("What changed in each version of FramePlayerX, newest first."))}</p>
${releases.map((release) => releaseHtml(release, language, t)).join("\n")}
      </article>
    </div>
`;
  return page({
    title: `${t("What's new")} · FramePlayerX`,
    description: t("What changed in each version of FramePlayerX, the VR video player for the Steam Frame and SteamVR: new features and fixes, newest first."),
    path: "changelog",
    nav: header("changelog"),
    footer,
    main,
    t,
  });
}

// The stable releases with something to list, newest first.
export async function readReleases(root) {
  const git = (...args) => execFileSync("git", args, { cwd: root, encoding: "utf8" }).split("\n").filter(Boolean);
  if (git("rev-parse", "--is-shallow-repository")[0] === "true") {
    throw new Error("a shallow clone can't tell which version shipped a change: git fetch --unshallow --tags");
  }

  // When each line was added. A file added twice counts from the first time.
  const added = new Map();
  let time = 0;
  for (const line of git("log", "--diff-filter=A", "--name-only", "--format=%ct", "--", LINES)) {
    if (/^\d+$/.test(line)) time = Number(line);
    else added.set(posix.basename(line), time);
  }

  const seen = new Set();
  const releases = [];
  for (const line of git("tag", "--list", "v*", "--sort=v:refname", "--format=%(refname:short) %(creatordate:unix)")) {
    const [tag, date] = line.split(" ");
    const [, name] = tag.match(/^v(\d+\.\d+\.\d+)$/) ?? [];
    if (!name) continue;
    const files = git("ls-tree", "--name-only", tag, LINES).map((file) => posix.basename(file)).filter((file) => !seen.has(file));
    files.forEach((file) => seen.add(file));
    files.sort((a, b) => added.get(a) - added.get(b) || (a < b ? -1 : 1));
    const changes = [];
    for (const file of files) {
      // As it is worded now; one since deleted is left out.
      const text = await readFile(join(root, LINES, file), "utf8").catch((error) => {
        if (error.code !== "ENOENT") throw error;
      });
      if (text) changes.push(JSON.parse(text));
    }
    if (changes.length) releases.push({ name, date: new Date(date * 1000), changes });
  }
  if (!releases.length) throw new Error("no release tags to make the changelog from: git fetch --tags");
  return releases.reverse();
}

function releaseHtml({ name, date, changes }, { code }, t) {
  const shown = date.toLocaleDateString(code === "en" ? "en-GB" : code, { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" });
  const lists = KINDS.map(([kind, title]) => {
    const lines = changes.filter((change) => change.kind === kind).map((change) => `          <li>${escape(change[code] ?? change.en)}</li>`);
    return lines.length ? `        <h3>${escape(t(title))}</h3>\n        <ul>\n${lines.join("\n")}\n        </ul>` : "";
  });
  return `        <h2 id="${name}">${name} <a class="anchor" href="#${name}" aria-label="${escape(t("Link to this version"))}">#</a></h2>
        <p class="release-date"><time datetime="${date.toISOString().slice(0, 10)}">${shown}</time> · <a href="${REPO}/releases/tag/v${name}">${escape(t("Release on GitHub"))}</a></p>
${lists.filter(Boolean).join("\n")}`;
}
