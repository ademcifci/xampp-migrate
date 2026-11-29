/** The one segmented stepper, shared by the component pages, Automatic upgrade and Update PHP.
 * Needs an element `#<prefix>-title`; the stepper goes right above it. */
export function buildStepper(prefix: string, stages: string[]) {
  const header = document.createElement("div");
  header.className = "component-stage-header";
  header.innerHTML = `<p id="${prefix}-stage" class="component-stage" role="status"></p><ol class="component-stages" aria-label="Stages"></ol>`;
  document.getElementById(`${prefix}-title`)!.before(header);
  header.querySelector("ol")!.append(...stages.map((stage) => Object.assign(document.createElement("li"), { textContent: stage })));
}

/** `index` null hides the stepper (screens that sit outside the stages). */
export function markStepper(prefix: string, stages: string[], index: number | null) {
  const status = document.getElementById(`${prefix}-stage`)!;
  const header = status.parentElement!;
  header.hidden = index === null;
  if (index === null) return;
  status.textContent = `Step ${index + 1} of ${stages.length} · ${stages[index]}`;
  header.querySelectorAll("li").forEach((item, i) => {
    item.classList.toggle("is-complete", i < index);
    if (i === index) item.setAttribute("aria-current", "step");
    else item.removeAttribute("aria-current");
  });
}

/** Presentation only. Backend status and each controller still decide which
 * operations are allowed; navigation never performs or finalizes an update. */
export class ComponentPages {
  private current = "";
  private readonly pages: HTMLElement[];
  constructor(
    private readonly prefix: string,
    private readonly definitions: Record<string, { title: string; stage: number; container?: string }>,
    private readonly stages: string[],
  ) {
    const app = document.getElementById(`${prefix}-app`)!;
    this.pages = [...app.querySelectorAll<HTMLElement>("[data-component-page]")];
    buildStepper(prefix, stages);
    const context = document.createElement("p");
    context.id = `${prefix}-context`;
    context.className = "component-context";
    context.hidden = true;
    document.getElementById(`${prefix}-title`)!.after(context);
  }
  get page() { return this.current; }
  context(root: string | null | undefined, installed?: string | null, target?: string | null) {
    const context = document.getElementById(`${this.prefix}-context`)!;
    context.textContent = [root, installed ? `Installed: ${installed}` : "", target ? `Target: ${target}` : ""].filter(Boolean).join(" · ");
    context.hidden = !context.textContent;
  }
  show(page: string, focus = true) {
    const definition = this.definitions[page];
    if (!definition) throw new Error(`Unknown component page: ${page}`);
    if (this.current && this.current !== page) {
      for (const previous of this.pages.filter((element) => !element.hidden)) {
        previous.querySelectorAll<HTMLInputElement>('input[type="password"]').forEach((field) => { field.value = ""; });
      }
    }
    this.current = page;
    const app = document.getElementById(`${this.prefix}-app`)!;
    app.dataset.currentPage = page;
    this.pages.forEach((element) => { element.hidden = element.dataset.componentPage !== (definition.container ?? page); });
    const title = document.getElementById(`${this.prefix}-title`)!;
    title.textContent = definition.title;
    document.title = `${definition.title} — XAMPP Toolbox`;
    markStepper(this.prefix, this.stages, definition.stage);
    if (focus) {
      title.focus({ preventScroll: true });
      app.scrollIntoView({ block: "start", behavior: "instant" });
    }
  }
}

/** "1 check" / "2 checks"; pass `many` for irregular plurals. */
export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

const DATE_FORMAT = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" });
/** "2028-02-16" -> "16 Feb 2028". Anything that isn't a date is returned as it came. */
export function readableDate(iso: string): string {
  const m = /^(\d{4}-\d{2}-\d{2})(?:$|T)/.exec(iso);
  return m ? DATE_FORMAT.format(new Date(`${m[1]}T00:00:00Z`)) : iso;
}
