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
    const header = document.createElement("div");
    header.className = "component-stage-header";
    header.innerHTML = `<p id="${prefix}-stage" class="component-stage" role="status"></p><ol class="component-stages" aria-label="Update stages"></ol>`;
    document.getElementById(`${prefix}-title`)!.before(header);
    const context = document.createElement("p");
    context.id = `${prefix}-context`;
    context.className = "component-context";
    context.hidden = true;
    document.getElementById(`${prefix}-title`)!.after(context);
    const list = header.querySelector("ol")!;
    stages.forEach((stage) => {
      const item = document.createElement("li");
      item.textContent = stage;
      list.append(item);
    });
    document.getElementById(`${prefix}-change-mode`)!.textContent = "Back to components";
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
    document.getElementById(`${this.prefix}-stage`)!.textContent = `Step ${definition.stage + 1} of ${this.stages.length} · ${this.stages[definition.stage]}`;
    app.querySelectorAll(".component-stages li").forEach((item, index) => {
      item.classList.toggle("is-complete", index < definition.stage);
      if (index === definition.stage) item.setAttribute("aria-current", "step");
      else item.removeAttribute("aria-current");
    });
    if (focus) {
      title.focus({ preventScroll: true });
      app.scrollIntoView({ block: "start", behavior: "instant" });
    }
  }
}
