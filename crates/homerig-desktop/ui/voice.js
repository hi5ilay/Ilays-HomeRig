// Typing with the voice through Whisper, and answers read aloud.

import { $, button, call, el, icon, toast } from "./dom.js";
import { entry } from "./connect.js";

const MAX_SECONDS = 300;

let app = {};
/** "idle", "listening" or "writing". */
let phase = "idle";
let since = 0;
let clock = 0;

export async function setup(options) {
  app = options;
  $("voice-stop").addEventListener("click", stop);
  $("voice-cancel").addEventListener("click", cancel);
  $("voice-language").addEventListener("change", async () => app.use(await call("set_voice_language", { detect: $("voice-language").value === "detect" })));
  addEventListener("keydown", onKey, true);
  const { listen } = window.__TAURI__.event;
  await listen("voice-level", ({ payload }) => $("voice").style.setProperty("--level", payload));
  await listen("voice-download", ({ payload: [id, percent] }) => {
    const action = document.querySelector(`#voice-models [data-id=${id}]`);
    if (action) action.textContent = `${percent}%`;
  });
}

function show(next) {
  phase = next;
  $("voice").hidden = next === "idle";
  $("voice").dataset.phase = next;
  $("voice-stop").hidden = $("voice-cancel").hidden = next === "writing";
  if (next === "writing") $("voice-text").textContent = "Writing it down";
}

function tick() {
  const seconds = Math.floor((Date.now() - since) / 1000);
  $("voice-text").textContent = `Listening ${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  if (seconds >= MAX_SECONDS) stop();
}

/** Starts listening, or stops and writes it down. */
export async function dictate() {
  if (phase === "listening") return stop();
  if (phase === "writing") return undefined;
  const isReady = await call("start_listening");
  if (isReady === false) {
    app.openSettings("voice");
    toast("Pick a voice model first.");
  }
  if (!isReady) return undefined;
  since = Date.now();
  show("listening");
  tick();
  clock = setInterval(tick, 250);
  return $("message").focus();
}

async function stop() {
  if (phase !== "listening") return;
  clearInterval(clock);
  show("writing");
  const text = await call("stop_listening");
  show("idle");
  if (text) insert(text);
  $("message").focus();
}

async function cancel() {
  if (phase !== "listening") return;
  clearInterval(clock);
  show("idle");
  await call("cancel_listening");
  $("message").focus();
}

/** Puts the text where the cursor is. Sending it stays up to the user. */
function insert(text) {
  const box = $("message");
  const before = box.value.slice(0, box.selectionStart);
  const after = box.value.slice(box.selectionEnd);
  const left = before && !/\s$/.test(before) ? " " : "";
  const right = after && !/^\s/.test(after) ? " " : "";
  box.setRangeText(`${left}${text}${right}`, box.selectionStart, box.selectionEnd, "end");
  box.dispatchEvent(new Event("input"));
}

function onKey(event) {
  if (phase !== "listening" || (event.key !== "Enter" && event.key !== "Escape")) return;
  event.preventDefault();
  event.stopPropagation();
  if (event.key === "Enter") stop();
  else cancel();
}

/** The list of voice models in the settings. */
export async function draw(settings) {
  $("voice-language").value = settings.voice.detectLanguage ? "detect" : "english";
  const models = (await call("voice_models")) ?? [];
  $("voice-models").replaceChildren(...models.map((model) => {
    const size = `${model.about}, ${Math.round(model.bytes / 1e6)} MB`;
    const pick = button(model.isInstalled ? "Use" : "Download", async () => {
      pick.disabled = true;
      if (!app.use(await call("use_voice_model", { id: model.id }))) await draw(settings);
    }, { "data-id": model.id });
    const remove = model.isInstalled && button("Delete", async () => {
      await call("delete_voice_model", { id: model.id });
      await draw(settings);
    });
    const actions = [remove, model.isChosen ? el("span", { class: "muted", text: "In use" }) : pick].filter(Boolean);
    return entry(model.name, size, ...actions);
  }));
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
