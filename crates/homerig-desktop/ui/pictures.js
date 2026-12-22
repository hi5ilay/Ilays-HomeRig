// Pictures that go along with a message.

import { $, button, call, el, icon } from "./dom.js";

let pictures = [];
let onChange = () => {};

export const names = () => pictures.map((picture) => picture.name);
export const urls = () => pictures.map((picture) => picture.url);
export const any = () => pictures.length > 0;

const read = (file) => new Promise((resolve, reject) => {
  const reader = new FileReader();
  reader.onload = () => resolve(reader.result);
  reader.onerror = () => reject(reader.error);
  reader.readAsDataURL(file);
});

export async function add(files) {
  for (const file of [...files].filter((f) => f.type.startsWith("image/"))) {
    const url = await read(file);
    const name = await call("save_image", { kind: file.type, data: url.slice(url.indexOf(",") + 1) });
    if (name) pictures = [...pictures, { name, url }];
  }
  draw();
}

export function clear() {
  pictures = [];
  draw();
}

function draw() {
  $("pictures").hidden = pictures.length === 0;
  $("pictures").replaceChildren(...pictures.map((picture) => {
    const remove = button("", () => { pictures = pictures.filter((p) => p !== picture); draw(); }, { class: "icon-button", "aria-label": "Remove this picture" });
    remove.append(icon("close"));
    return el("div", {}, el("img", { src: picture.url, alt: "Picture to send" }), remove);
  }));
  onChange();
}

export function setup(options) {
  onChange = options.onChange;
  const picker = $("picture-file");
  $("add-picture").addEventListener("click", () => picker.click());
  picker.addEventListener("change", async () => { await add(picker.files); picker.value = ""; });
  addEventListener("dragover", (event) => event.preventDefault());
  addEventListener("drop", (event) => { event.preventDefault(); add(event.dataTransfer.files); });
  $("message").addEventListener("paste", (event) => {
    const files = [...event.clipboardData.files].filter((f) => f.type.startsWith("image/"));
    if (files.length === 0) return;
    event.preventDefault();
    add(files);
  });
}
