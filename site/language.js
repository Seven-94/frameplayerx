// Offers the page in the language the browser is set to, when it is there in
// that one. Runs before the page is drawn, so that nothing moves.
{
  const offer = document.querySelector(".offer");
  const tag = (language) => language.toLowerCase().startsWith("zh")
    ? `zh-${new Intl.Locale(language).maximize().script}` : language.split("-")[0];
  const wanted = tag(navigator.language);
  const link = offer.querySelector(`a[hreflang="${wanted}"]`);
  if (link && wanted !== document.documentElement.lang) {
    offer.replaceChildren(link);
    offer.hidden = false;
  }
}

// The menu of languages opens without scripts. This closes it again.
{
  const openMenu = () => document.querySelector(".language-menu[open]");
  document.addEventListener("click", ({ target }) => {
    const menu = openMenu();
    if (menu && !menu.contains(target)) menu.open = false;
  });
  document.addEventListener("keydown", ({ key }) => {
    const menu = openMenu();
    if (key !== "Escape" || !menu) return;
    menu.open = false;
    menu.querySelector("summary").focus();
  });
}
