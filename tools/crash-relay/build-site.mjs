import { cp, mkdir, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises";
import { dirname, extname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { changelogPage, readReleases } from "./changelog.mjs";
import { buildGuides } from "./guide.mjs";
import { localize, problems, readLanguages, readOffers, translateHtml, updateTranslations } from "./languages.mjs";
import { fillPage, readLayout } from "./layout.mjs";
import { zip } from "./zip.mjs";

// --update also rewrites site/i18n/ with the texts to translate. --check fails
// when a translation is missing, names something by another name than the app or
// has other links than the English.
const { values: options } = parseArgs({ options: { update: { type: "boolean" }, check: { type: "boolean" } } });
const root = await realpath(fileURLToPath(new URL("../../", import.meta.url)));
const dist = join(root, "dist");
const output = join(dist, "website");

// Keep website files separate from the release archives also built in dist/.
await mkdir(dist, { recursive: true });
if (await realpath(dist) !== dist) throw new Error("dist/ must be inside this checkout");
const existingOutput = await realpath(output).catch((error) => {
  if (error.code !== "ENOENT") throw error;
});
if (existingOutput && existingOutput !== output) throw new Error("dist/website/ must be inside dist/");
await rm(output, { recursive: true, force: true });
await cp(join(root, "site"), output, { recursive: true });
await rm(join(output, "parts"), { recursive: true });
await rm(join(output, "i18n"), { recursive: true });
await mkdir(join(output, "assets"), { recursive: true });
await cp(join(root, "assets", "logo.svg"), join(output, "assets", "logo.svg"));
// What `curl -fsSL https://frameplayerx.org.uk/install.sh | bash` runs.
await cp(join(root, "tools", "frame-desktop-install", "install.sh"), join(output, "install.sh"));
// The app's own font, so the site's text looks like the headset's.
const fonts = join(root, "crates", "frameplayerx", "assets", "fonts");
await mkdir(join(output, "fonts"), { recursive: true });
for (const file of ["Inter-Regular.ttf", "Inter-SemiBold.ttf", "Inter-Bold.ttf", "Inter-LICENSE.txt"]) {
  await cp(join(fonts, file), join(output, "fonts", file));
}
// The example add-ons, ready to add to the app.
const addOns = join(root, "docs", "add-ons");
await mkdir(join(output, "add-ons"), { recursive: true });
for (const name of await readdir(addOns)) {
  const names = (await readdir(join(addOns, name), { recursive: true })).filter((file) => extname(file));
  const files = await Promise.all(names.map((file) => file.replaceAll("\\", "/")).sort().map(async (file) => (
    { name: file, data: await readFile(join(addOns, name, file)) })));
  await writeFile(join(output, "add-ons", `${name}.zip`), zip(files));
}

// The page that only opens Frame Control has neither header nor footer.
const files = (await readdir(join(root, "site"))).filter((file) => file.endsWith(".html") && file !== "frame-control.html");
const releases = await readReleases(root);
const languages = await readLanguages(root);
const offers = readOffers(languages);
for (const language of languages) {
  const layout = await readLayout(root, language);
  // Writes a finished page. A language's home page is /de, not /de/.
  const write = async (path, html) => {
    const file = join(output, language.dir, `${path || (language.dir ? `../${language.dir}` : "index")}.html`);
    await mkdir(dirname(file), { recursive: true });
    await writeFile(file, localize(html, language, path, offers));
  };
  for (const file of files) {
    const path = file.replace(/\.html$/, "").replace(/^index$/, "");
    let html = (await readFile(join(root, "site", file), "utf8")).replaceAll("\r\n", "\n");
    if (language.code !== "en") html = translateHtml(html, language.t, `site/${file}`);
    await write(path, fillPage(html, path, layout).replace("<!-- latest version -->", releases[0].name));
  }
  await buildGuides({ root, output, layout, language, write });
  await write("changelog", changelogPage(releases, layout, language));
}

let incomplete = false;
for (const language of languages.filter((one) => one.used)) {
  if (options.update) await updateTranslations(language);
  const { missing, misnamed, altered } = problems(language);
  console.log(`${language.code}: ${language.used.size - missing.length} of ${language.used.size} texts translated`);
  if (!options.check) continue;
  for (const id of missing) console.log(`  not translated: ${id}`);
  for (const { id, label, names } of misnamed) console.log(`  “${label}” is “${names.join("” or “")}” in the app: ${id}`);
  for (const id of altered) console.log(`  links, code or placeholders differ: ${id}`);
  incomplete ||= missing.length + misnamed.length + altered.length > 0;
}
if (incomplete) process.exitCode = 1;

// Every page for search engines, except the 404 page and the page that only
// opens Frame Control.
const unlisted = /(^|\/)404\.html$|^frame-control\.html$/;
const pages = (await readdir(output, { recursive: true }))
  .map((file) => file.replaceAll("\\", "/"))
  .filter((file) => file.endsWith(".html") && !unlisted.test(file))
  .map((file) => file.replace(/\.html$/, "").replace(/^index$/, ""))
  .sort();
const urls = pages.map((page) => `  <url><loc>https://frameplayerx.org.uk/${page}</loc></url>`);
await writeFile(join(output, "sitemap.xml"), `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${urls.join("\n")}
</urlset>
`);
