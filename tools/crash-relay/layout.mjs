// The header and footer every page shares, from site/parts/. Pages say where
// they go with <!-- header --> and <!-- footer -->.
import { readFile } from "node:fs/promises";
import { join } from "node:path";

export async function readLayout(root) {
  const part = async (name) =>
    (await readFile(join(root, "site", "parts", `${name}.html`), "utf8")).replaceAll("\r\n", "\n");
  const shared = await part("header");
  return {
    // The header, with the menu's link to `path` marked as the current page.
    header: (path) => shared.replace(`<a href="/${path}">`, `<a href="/${path}" aria-current="page">`),
    footer: await part("footer"),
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
