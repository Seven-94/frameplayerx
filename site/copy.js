// Copies a command to the clipboard. The button starts hidden, so without
// scripts there is only the command to select.
for (const button of document.querySelectorAll("button[data-copy]")) {
  const command = document.getElementById(button.dataset.copy);
  const said = button.querySelector("span");
  const label = said.textContent;
  let reset;
  button.hidden = !navigator.clipboard;
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(command.textContent);
      said.textContent = button.dataset.sayCopied;
    } catch {
      // Refused by the browser: select it, ready to copy by hand.
      getSelection().selectAllChildren(command);
      said.textContent = button.dataset.saySelected;
    }
    clearTimeout(reset);
    reset = setTimeout(() => { said.textContent = label; }, 2000);
  });
}
