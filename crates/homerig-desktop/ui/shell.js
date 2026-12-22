// The shell panel: real terminals, each in its own tab.

import * as chat from "./chat.js";
import { $, button, call, el, icon } from "./dom.js";
import { FitAddon } from "./vendor/addon-fit.mjs";
import { Terminal } from "./vendor/xterm.mjs";

const NAMES = { shell: "Shell", claude: "Claude Code", codex: "Codex" };
const tabs = new Map();
/** Output that arrives before the tab knows its own id. */
const early = new Map();
let current = null;

const bytes = (base64) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));

/** A color of the page as plain rgb, which is all the terminal reads. */
function color(name) {
  const probe = el("i", { style: `color: var(${name})` });
  document.body.append(probe);
  const value = getComputedStyle(probe).color;
  probe.remove();
  return value;
}

const theme = () => ({ background: color("--bg"), foreground: color("--text"), cursor: color("--text"), cursorAccent: color("--bg"), selectionBackground: matchMedia("(prefers-color-scheme: dark)").matches ? "#ffffff33" : "#00000026" });

/** Opens a tab. `start` gets the size and returns the terminal's id. */
async function openTab(name, start) {
  $("shell").hidden = false;
  const screen = el("div", { class: "screen" });
  $("screens").append(screen);
  const terminal = new Terminal({ fontFamily: '"Cascadia Code", "Cascadia Mono", Consolas, monospace', fontSize: 13, theme: theme(), cursorBlink: true, scrollback: 5000 });
  const fit = new FitAddon();
  terminal.loadAddon(fit);
  show(screen);
  terminal.open(screen);
  fit.fit();
  const id = await start(terminal.cols, terminal.rows);
  if (!id) {
    terminal.dispose();
    screen.remove();
    select(current);
    if (tabs.size === 0) $("shell").hidden = true;
    return undefined;
  }
  tabs.set(id, { name, screen, terminal, fit, ended: false });
  terminal.onData((data) => { if (!tabs.get(id)?.ended) call("write_terminal", { id, data }); });
  terminal.onResize(({ cols, rows }) => call("resize_terminal", { id, cols, rows }));
  terminal.attachCustomKeyEventHandler((event) => handleKey(event, terminal));
  (early.get(id) ?? []).forEach(receive);
  early.delete(id);
  select(id);
  return id;
}

function handleKey(event, terminal) {
  if (event.type !== "keydown" || !event.ctrlKey) return true;
  if (event.key === "`") return false;
  if (event.key.toLowerCase() === "c" && terminal.hasSelection()) {
    navigator.clipboard.writeText(terminal.getSelection());
    terminal.clearSelection();
    return false;
  }
  // The page's own paste reaches the terminal; ^V would arrive as well.
  return event.key.toLowerCase() !== "v";
}

export const open = (program = "shell") => openTab(NAMES[program], (cols, rows) => call("open_terminal", { id: chat.currentId(), program, cols, rows }));
export const openWith = (name, start) => openTab(name, start);

function receive({ id, data, ended }) {
  const tab = tabs.get(id);
  if (!tab) {
    early.set(id, [...(early.get(id) ?? []), { id, data, ended }]);
    return;
  }
  if (data) tab.terminal.write(bytes(data));
  if (ended) {
    tab.ended = true;
    tab.terminal.write("\r\n\x1b[2mThis has ended. You can close the tab.\x1b[0m\r\n");
    drawTabs();
  }
}

function show(screen) {
  [...$("screens").children].forEach((node) => { node.hidden = node !== screen; });
}

function select(id) {
  current = tabs.has(id) ? id : [...tabs.keys()].pop() ?? null;
  const tab = tabs.get(current);
  drawTabs();
  if (!tab) return;
  show(tab.screen);
  tab.fit.fit();
  tab.terminal.focus();
}

function drawTabs() {
  $("tabs").replaceChildren(...[...tabs].map(([id, tab]) => {
    const close = button("", () => closeTab(id), { class: "icon-button", "aria-label": `Close ${tab.name}` });
    close.append(icon("close"));
    return el("div", { class: `tab${id === current ? " current" : ""}${tab.ended ? " ended" : ""}` },
      button(tab.name, () => select(id), { class: "open", role: "tab", "aria-selected": String(id === current) }), close);
  }));
}

async function closeTab(id) {
  const tab = tabs.get(id);
  tabs.delete(id);
  tab.terminal.dispose();
  tab.screen.remove();
  await call("close_terminal", { id });
  if (tabs.size === 0) $("shell").hidden = true;
  select(current);
}

export async function toggle() {
  if (tabs.size === 0) return open();
  $("shell").hidden = !$("shell").hidden;
  if (!$("shell").hidden) select(current);
  else $("message").focus();
  return undefined;
}

function resize(event) {
  event.preventDefault();
  const panel = $("shell");
  const [startY, startHeight] = [event.clientY, panel.offsetHeight];
  const move = ({ clientY }) => { panel.style.height = `${Math.max(120, Math.min(startHeight + startY - clientY, innerHeight - 220))}px`; };
  const stop = () => { removeEventListener("pointermove", move); removeEventListener("pointerup", stop); };
  addEventListener("pointermove", move);
  addEventListener("pointerup", stop);
}

export async function setup() {
  $("new-shell").addEventListener("click", () => open());
  $("hide-shell").addEventListener("click", toggle);
  $("toggle-shell").addEventListener("click", toggle);
  $("shell-edge").addEventListener("pointerdown", resize);
  addEventListener("keydown", (event) => {
    if (event.ctrlKey && event.key === "`") { event.preventDefault(); toggle(); }
  });
  new ResizeObserver(() => { if (!$("shell").hidden) tabs.get(current)?.fit.fit(); }).observe($("screens"));
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => tabs.forEach((tab) => { tab.terminal.options.theme = theme(); }));
  await window.__TAURI__.event.listen("terminal", ({ payload }) => receive(payload));
}

