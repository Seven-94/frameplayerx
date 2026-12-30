// The header and footer every page shares, from site/parts/. Pages say where
// they go with <!-- header --> and <!-- footer -->.
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { translateHtml } from "./languages.mjs";

// The layout in a language, whose offers to read the page in it and note on
// its translation are left out where they don't apply.
export async function readLayout(root, language) {
  const part = async (name) => {
    const file = `site/parts/${name}.html`;
    const html = (await readFile(join(root, file), "utf8")).replaceAll("\r\n", "\n");
    return language.code === "en" ? html : translateHtml(html, language.t, file);
  };
  const shared = await part("header");
  const footer = await part("footer");
  return {
    // The header, with the menu's link to `path` marked as the current page.
    header: (path) => shared.replace(`<a href="/${path}">`, `<a href="/${path}" aria-current="page">`),
    footer: language.code === "en" ? footer.replace(/ *<p class="translated">.*<\/p>\n/, "") : footer,
  };
}

// A page of site/ with its header and footer filled in.
export function fillPage(html, path, layout) {
  const text = html.replaceAll("\r\n", "\n");
  for (const name of ["header", "footer"]) {
    if (!text.includes(`  <!-- ${name} -->\n`)) throw new Error(`site/${path || "index"}.html has no <!-- ${name} -->`);
  }
  return text
    .replace("  <!-- header -->\n", () => layout.header(path))
    .replace("  <!-- footer -->\n", () => layout.footer);
}
