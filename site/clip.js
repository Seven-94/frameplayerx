// The short silent clips: each plays while the mouse is over it, then goes back
// to its picture. A tap or the keyboard starts and stops it too. Where less
// motion is asked for, the mouse has to click.
const still = matchMedia("(prefers-reduced-motion: reduce)").matches;

const seen = new IntersectionObserver((entries) => {
  for (const { target, isIntersecting } of entries) if (!isIntersecting) stop(target);
});

const playing = (clip) => clip.dataset.playing !== undefined;

function start(clip) {
  if (playing(clip)) return;
  clip.dataset.playing = "";
  const button = clip.querySelector("button");
  button.setAttribute("aria-label", button.dataset.sayStop);
  clip.querySelector("video").play().catch((error) => {
    // stop() aborts a clip that is still loading, which may have started again.
    if (error.name !== "AbortError") stop(clip);
  });
}

function stop(clip) {
  if (!playing(clip)) return;
  delete clip.dataset.playing;
  const button = clip.querySelector("button");
  button.setAttribute("aria-label", button.dataset.sayPlay);
  clip.querySelector("video").load();
}

for (const clip of document.querySelectorAll(".clip")) {
  const button = clip.querySelector("button");
  let hovered = false;
  button.hidden = false;
  // Not pointerenter, which also comes when the page scrolls under the mouse.
  button.addEventListener("pointermove", ({ pointerType }) => {
    if (still || pointerType === "touch") return;
    hovered = true;
    start(clip);
  });
  button.addEventListener("pointerleave", () => {
    if (hovered) stop(clip);
    hovered = false;
  });
  button.addEventListener("click", () => {
    if (!playing(clip)) start(clip);
    else if (!hovered) stop(clip);
  });
  seen.observe(clip);
}
