// The two larger charts: a line over time, and columns per hour or day.

import { el } from "./dom.js";

const NS = "http://www.w3.org/2000/svg";
const PAD = { left: 72, right: 10, top: 10, bottom: 24 };

function shape(tag, attributes, text) {
  const node = document.createElementNS(NS, tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  if (text != null) node.textContent = text;
  return node;
}

/** A round number at or above `value`, so that the scale reads well. */
function roundUp(value) {
  if (!(value > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  return [1, 2, 2.5, 5, 10].map((step) => step * power).find((step) => step >= value);
}

class Chart {
  constructor(height, label) {
    this.height = height;
    this.svg = shape("svg", { class: "chart", role: "img", "aria-label": label });
    this.tip = el("span", { class: "tip", hidden: true });
    this.node = el("div", { class: "chart-box" }, this.svg, this.tip);
    this.node.addEventListener("pointermove", (event) => this.point(event.clientX - this.node.getBoundingClientRect().left));
    this.node.addEventListener("pointerleave", () => this.leave());
    new ResizeObserver(() => this.draw()).observe(this.node);
  }

  frame(top, format) {
    this.width = Math.max(this.node.clientWidth, 200);
    this.svg.setAttribute("viewBox", `0 0 ${this.width} ${this.height}`);
    this.svg.setAttribute("height", this.height);
    this.inner = { width: this.width - PAD.left - PAD.right, height: this.height - PAD.top - PAD.bottom };
    this.y = (value) => PAD.top + this.inner.height * (1 - Math.min(value / top, 1));
    const lines = [0, 0.5, 1].flatMap((share) => [
      shape("line", { class: "grid", x1: PAD.left, x2: this.width - PAD.right, y1: this.y(top * share), y2: this.y(top * share) }),
      shape("text", { x: PAD.left - 8, y: this.y(top * share) + 4, "text-anchor": "end" }, format(top * share)),
    ]);
    this.svg.replaceChildren(...lines);
  }

  under(x, anchor, text) {
    this.svg.append(shape("text", { x, y: this.height - 6, "text-anchor": anchor }, text));
  }

  say(x, text) {
    this.tip.hidden = false;
    this.tip.textContent = text;
    const half = this.tip.offsetWidth / 2;
    this.tip.style.left = `${Math.min(Math.max(x, half), this.width - half)}px`;
  }

  leave() {
    this.tip.hidden = true;
    this.mark?.remove();
  }
}

export class LineChart extends Chart {
  /** `points` are `{ at, value }`; the line breaks where a value is missing. */
  show({ points, format, max, span }) {
    Object.assign(this, { points, format, max, span });
    this.draw();
    if (this.lastX != null && !this.tip.hidden) this.point(this.lastX);
  }

  draw() {
    if (!this.points) return;
    const known = this.points.filter((p) => p.value !== null);
    this.frame(this.max ?? roundUp(Math.max(0, ...known.map((p) => p.value))), this.format);
    this.end = this.points.at(-1)?.at ?? Date.now();
    this.x = (at) => PAD.left + this.inner.width * (1 - (this.end - at) / this.span);
    let isOpen = false;
    const path = this.points.filter((p) => p.at >= this.end - this.span).map(({ at, value }) => {
      const step = value === null ? "" : `${isOpen ? "L" : "M"}${this.x(at).toFixed(1)} ${this.y(value).toFixed(1)}`;
      isOpen = value !== null;
      return step;
    }).join("");
    this.svg.append(shape("path", { class: "line", d: path }));
    this.under(PAD.left, "start", `${Math.round(this.span / 60_000)} min ago`);
    this.under(this.width - PAD.right, "end", "now");
  }

  point(x) {
    this.lastX = x;
    const at = this.end - this.span * (1 - (x - PAD.left) / this.inner.width);
    const near = this.points.filter((p) => p.value !== null).reduce((best, p) => (!best || Math.abs(p.at - at) < Math.abs(best.at - at) ? p : best), null);
    this.mark?.remove();
    if (!near || Math.abs(near.at - at) > this.span / 20) return this.leave();
    const place = this.x(near.at);
    this.mark = shape("line", { class: "cursor", x1: place, x2: place, y1: PAD.top, y2: PAD.top + this.inner.height });
    this.svg.append(this.mark);
    return this.say(place, `${this.format(near.value)} at ${new Date(near.at).toLocaleTimeString()}`);
  }
}

export class ColumnChart extends Chart {
  /** `columns` are `{ label, value }`. */
  show({ columns, format }) {
    Object.assign(this, { columns, format });
    this.draw();
  }

  draw() {
    if (!this.columns) return;
    this.frame(roundUp(Math.max(0, ...this.columns.map((c) => c.value))), this.format);
    this.step = this.inner.width / this.columns.length;
    const width = Math.min(this.step - 2, 26);
    const base = PAD.top + this.inner.height;
    this.columns.forEach(({ value }, index) => {
      if (!(value > 0)) return;
      const x = PAD.left + this.step * (index + 0.5) - width / 2;
      const top = Math.min(this.y(value), base - 2);
      const r = Math.min(4, width / 2, base - top);
      this.svg.append(shape("path", { class: "column", d: `M${x} ${base}V${top + r}q0 ${-r} ${r} ${-r}h${width - 2 * r}q${r} 0 ${r} ${r}V${base}z` }));
    });
    this.under(PAD.left, "start", this.columns[0].label);
    this.under(this.width - PAD.right, "end", this.columns.at(-1).label);
  }

  point(x) {
    const index = Math.floor((x - PAD.left) / this.step);
    const column = this.columns?.[index];
    this.svg.querySelectorAll(".column").forEach((node) => node.classList.remove("near"));
    if (!column) return this.leave();
    return this.say(PAD.left + this.step * (index + 0.5), `${column.label}: ${this.format(column.value)}`);
  }
}
