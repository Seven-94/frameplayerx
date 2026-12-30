// Shows the cinemas one after the other while they are on the screen, until
// someone picks one, clicks the picture or gets there with the keyboard. Each
// lasts as long as the line over its name takes to fill, in site.css.
const rooms = document.querySelector(".rooms");
const buttons = [...rooms.querySelectorAll("input")];

if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
  const watcher = new IntersectionObserver(([{ isIntersecting }]) => {
    rooms.dataset.playing = isIntersecting ? "" : "off-screen";
  }, { threshold: 0.4 });
  watcher.observe(rooms);

  rooms.addEventListener("animationend", () => {
    const at = buttons.findIndex((button) => button.checked);
    buttons[(at + 1) % buttons.length].checked = true;
  });

  const stop = () => {
    watcher.disconnect();
    delete rooms.dataset.playing;
  };
  rooms.addEventListener("click", stop, { once: true });
  rooms.addEventListener("focusin", stop, { once: true });
}
