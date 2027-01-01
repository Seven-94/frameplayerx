// Plays the main page's tour while it is on the screen, over and over, until
// someone picks a step, which then plays once and stays. A click on the picture
// stops it and starts it again. It only counts --at; site.css says what happens
// when. Where less motion is asked for, site.css shows still pictures instead.
const tour = document.querySelector(".tour");
const view = tour.querySelector(".tour-view");
const dot = tour.querySelector(".tour-dot");
const laser = tour.querySelector(".tour-laser");
const film = tour.querySelector("video");
const buttons = [...tour.querySelectorAll("input")];

// How long --at takes from 0 to 1, in milliseconds, and where it starts again.
const LASTS = 15000, END = 1.24;
// When each step starts, and where it stays once picked.
const STARTS = [0, 0.24, 0.61], STAYS = [0.212, 0.6, 1.18];
// When the hall's film starts.
const FILM = 0.88;

// In the panel's own pixels: its size, the middle of the server's tile, and the
// film's card, with how much of its width the hall's screen shows.
const PANEL = { width: 1600, height: 1000 }, SERVER = 880, CARD = { x: 195, y: 732.5, shown: 332 * 1228 / 1525 };
// The hall's shape, and its screen in it.
const HALL = 1.6, SCREEN = { width: 0.4591, height: 0.5133, y: 0.485 };

let at = 0;
let going = true;
let until = END;
let seen = false;
let frame = 0;
let last;

function measure() {
  const { clientWidth: width, clientHeight: height } = view;
  if (!width) return;
  // A narrow view shows a part of the panel at a time, large enough to read.
  const narrow = width < height;
  const panel = narrow ? 0.92 * height / PANEL.height : Math.min(0.9 * width / PANEL.width, 0.88 * height / PANEL.height);
  const half = width / 2 / panel;
  const start = narrow ? half - 20 : PANEL.width / 2;
  const end = narrow ? SERVER : PANEL.width / 2;
  // The card from the middle of the view.
  const x = (CARD.x - start) * panel, y = (CARD.y - PANEL.height / 2) * panel;
  const hall = Math.max(width, height * HALL);
  // Large enough for the hall's screen, and the card on it, to fill the view.
  const zoom = 1.02 * Math.max(width / (SCREEN.width * hall), height / (SCREEN.height * hall / HALL));
  const set = (name, value) => view.style.setProperty(name, value);
  set("--panel", panel);
  set("--left", `${-start}px`);
  set("--server", `${-end}px`);
  set("--card-x", `${width / 2 + x}px`);
  set("--card-y", `${height / 2 + y}px`);
  set("--card-dx", `${-x}px`);
  set("--card-dy", `${-y}px`);
  set("--card", zoom * SCREEN.width * hall / CARD.shown / panel);
  set("--hall", zoom);
  set("--hall-width", `${hall}px`);
  set("--hall-shift", `${(0.5 - SCREEN.y) * hall / HALL}px`);
  draw();
}

function draw() {
  tour.style.setProperty("--at", at);
  const button = buttons[STARTS.findLastIndex((start) => at >= start)];
  if (!button.checked) button.checked = true;
  const around = view.getBoundingClientRect();
  const { left, top, width, height } = dot.getBoundingClientRect();
  const x = left + width / 2 - around.left, y = top + height / 2 - around.top;
  const toX = around.width * 0.68 - x, toY = around.height * 1.1 - y;
  laser.style.transform = `translate(${x}px, ${y}px) rotate(${Math.atan2(toY, toX)}rad) scaleX(${Math.hypot(toX, toY) / 1000})`;
}

// The film plays through once, and over and over where a pick stays.
function playFilm() {
  if (at >= FILM && seen && (going || at >= until)) {
    if (film.paused) film.play().catch(() => {});
    return;
  }
  film.pause();
  if (at < FILM && film.currentTime) film.currentTime = 0;
}

function step(now) {
  frame = 0;
  if (!going || !seen || !view.clientWidth) return;
  // A page that was in the background goes on where it was.
  at += Math.min(now - (last ?? now), 100) / LASTS;
  last = now;
  if (at >= until) {
    going = until === END;
    at = going ? 0 : until;
  }
  draw();
  playFilm();
  run();
}

function run() {
  if (going && seen) frame ||= requestAnimationFrame(step);
  else last = undefined;
}

// The step stays once it has played.
function stay(index) {
  delete tour.dataset.playing;
  until = STAYS[index];
}

tour.dataset.playing = "";
tour.addEventListener("focusin", () => stay(buttons.findIndex((button) => button.checked)));
buttons.forEach((button, index) => button.addEventListener("click", () => {
  stay(index);
  at = STARTS[index];
  going = true;
  run();
}));
view.addEventListener("click", () => {
  going = !going;
  if (going) {
    tour.dataset.playing = "";
    until = END;
  }
  playFilm();
  run();
});

new IntersectionObserver(([{ isIntersecting }]) => {
  seen = isIntersecting;
  playFilm();
  run();
}, { threshold: 0.4 }).observe(view);
new ResizeObserver(measure).observe(view);
