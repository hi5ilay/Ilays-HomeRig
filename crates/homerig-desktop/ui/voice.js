// Voice typing, and answers read aloud. Both are done by Windows itself.

import { $, button, call, el, icon, toast } from "./dom.js";

export async function dictate() {
  $("message").focus();
  await call("dictate");
}

/** Reads an answer without its code. Asking again while it reads stops it. */
export function speak(body) {
  if (speechSynthesis.speaking) {
    speechSynthesis.cancel();
    return;
  }
  if (!body) {
    toast("There is no answer to read yet.");
    return;
  }
  const copy = body.cloneNode(true);
  copy.querySelectorAll(".code, table").forEach((node) => node.remove());
  speechSynthesis.speak(new SpeechSynthesisUtterance(copy.textContent.trim() || "This answer is only code."));
}

/** The small buttons below the latest answer. */
export function answerTools(body) {
  const tool = (name, picture, click) => {
    const node = button("", click, { class: "icon-button", "aria-label": name, title: name });
    node.append(icon(picture));
    return node;
  };
  const copy = async () => {
    await navigator.clipboard.writeText(body.innerText);
    toast("Copied");
  };
  return el("div", { class: "answer-tools" }, tool("Copy this answer", "copy", copy), tool("Read aloud", "speaker", () => speak(body)));
}
