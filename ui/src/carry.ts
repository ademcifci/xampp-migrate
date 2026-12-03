// Shared grouped review for automatic and Advanced upgrades.
// The backend applies and rebuilds the selected choices.
import { plural } from "./component-pages";
export type CarryState = "undecided" | "carried" | "left" | "not_applied";
export type CarryItem = {
    id: string;
    kind: "php_setting" | "database_setting" | "apache_directive" | "apache_block" | "content" | "replaced_file";
    file: string;
    title: string;
    detail: string;
    carryable: boolean;
    why_not: string | null;
    requires: string[];
    state: CarryState;
    problem: string | null;
    tier?: "decide" | "routine" | "info";
    recommend?: CarryChoice | null;
    reason?: string;
    folder?: string | null;
};
export type CarryView = {
    kept_php_note?: string | null;
    items: CarryItem[];
    unsettled: number;
    needs_rebuild?: boolean;
    needs_restart?: boolean;
    carry_mailpit_messages?: boolean | null;
    decide_open?: number;
    routine_groups_open?: number;
    info?: number;
    folders?: {
        folder: string;
        count: number;
        settled: boolean;
    }[];
};
export type CarryChoice = "carry" | "leave";
function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
    const node = document.createElement(tag);
    if (className)
        node.className = className;
    if (text !== undefined)
        node.textContent = text;
    return node;
}
export function renderCarryPanel(host: HTMLElement, view: CarryView, options: {
    idPrefix: string;
    onApply: (choices: Record<string, CarryChoice>, carryMailpitMessages?: boolean, acceptedGroups?: string[]) => Promise<void>;
    onDirty?: (dirty: boolean) => void;
}) {
    host.replaceChildren();
    if (view.kept_php_note) host.append(el("p", "result-line", view.kept_php_note));
    const choices: Record<string, CarryChoice> = {};
    const initial: Record<string, CarryChoice> = {};
    const accepted = new Set<string>();
    const tier = (item: CarryItem) => item.tier ?? (item.carryable ? "decide" : "info");
    for (const item of view.items) {
        const choice = item.state === "left" ? "leave" : (item.state === "carried" || item.state === "not_applied") && item.carryable ? "carry" : undefined;
        if (choice)
            initial[item.id] = choices[item.id] = choice;
    }
    const folders = new Map<string, CarryItem[]>();
    for (const item of view.items.filter(i => tier(i) === "routine")) {
        const folder = item.folder ?? "Other routine files";
        if (!folders.has(folder))
            folders.set(folder, []);
        folders.get(folder)!.push(item);
    }
    let messages = view.carry_mailpit_messages ?? undefined;
    let query = "";
    let filter = "all";
    const limits = new Map<string, number>();
    const open = new Set<string>(["decide"]);
    const lead = el("p", undefined, "Your new install is ready. Some files and settings in your current install aren't in it. Most are routine and have a recommended choice. Anything you leave stays in the rollback folder, so you can copy it over later.");
    const summary = el("p", "result-line");
    summary.setAttribute("aria-live", "polite");
    const search = el("input");
    search.type = "search";
    search.placeholder = "Search files and settings";
    search.setAttribute("aria-label", "Search files and settings");
    const select = el("select");
    select.setAttribute("aria-label", "Show");
    for (const [value, label] of [["all", "All"], ["open", "Needs decision"], ["carry", "Will carry"], ["leave", "Will leave"]]) {
        const o = el("option", undefined, label);
        o.value = value;
        select.append(o);
    }
    const groups = el("div");
    const bulk = el("div", "action-row");
    const accept = el("button", "secondary", "Accept recommendations for all undecided items");
    accept.type = "button";
    const bulkChoices = (["carry", "leave"] as CarryChoice[]).map(value => {
        const button = el("button", "secondary", `${value === "carry" ? "Bring over" : "Leave"} all undecided`);
        button.type = "button";
        button.addEventListener("click", () => {
            for (const item of view.items) {
                if (tier(item) !== "info" && !choices[item.id] && (value === "leave" || item.carryable)) choices[item.id] = value;
            }
            refresh();
            redrawFocused(button);
        });
        return { button, value };
    });
    accept.addEventListener("click", () => {
        for (const item of view.items) {
            if (tier(item) !== "info" && !choices[item.id] && item.recommend && (item.recommend === "leave" || item.carryable)) choices[item.id] = item.recommend;
        }
        refresh();
        redrawFocused(accept);
    });
    bulk.append(accept, ...bulkChoices.map(choice => choice.button));
    const apply = el("button", "primary-action", "Apply my choices");
    apply.type = "button";
    const actions = el("div", "action-row");
    actions.append(apply);
    const status = el("p", "result-line");
    status.id = `${options.idPrefix}-carry-status`;
    status.setAttribute("role", "status");
    status.tabIndex = -1;
    host.append(lead, summary, search, select, bulk,
        el("p", "field-hint", "These buttons cover every undecided item in the review, including routine files, other pages and items hidden by search or filters. Existing choices are kept. Apply my choices rebuilds the test copy."),
        groups, actions, status);
    const folderSettled = (name: string, items: CarryItem[]) => accepted.has(name) || items.every(i => !!choices[i.id]);
    const dirty = () => messages !== (view.carry_mailpit_messages ?? undefined) || accepted.size > 0 || view.items.some(i => choices[i.id] !== initial[i.id] || (i.state === "not_applied" && !!choices[i.id]));
    function refresh() {
        const pending = view.items.filter(i => tier(i) === "decide" && !choices[i.id]);
        const decideOpen = pending.length;
        const manualOpen = pending.filter(i => !i.recommend).length;
        const folderOpen = [...folders].filter(([name, items]) => !folderSettled(name, items)).length;
        const changed = dirty();
        summary.textContent = `${plural(decideOpen, "item")} ${decideOpen === 1 ? "needs" : "need"} your decision and ${plural(folderOpen, "routine group")} ${folderOpen === 1 ? "needs" : "need"} your OK - ${plural(view.items.filter(i => tier(i) === "routine").length, "routine file")} - ${plural(view.items.filter(i => tier(i) === "info").length, "item")} ${view.items.filter(i => tier(i) === "info").length === 1 ? "stays" : "stay"} in the rollback folder${messages === undefined ? "" : ` - Mailpit messages: ${messages ? "bring over" : "leave"}`}`;
        apply.disabled = decideOpen + folderOpen > 0 || !changed;
        options.onDirty?.(changed);
        status.textContent = decideOpen + folderOpen ? `${plural(decideOpen, "item")} and ${plural(folderOpen, "group")} still need your choice.` : changed ? "Every item has a choice. Apply to rebuild the new install with them." : "Your choices are applied.";
        if (manualOpen) status.textContent += ` ${plural(manualOpen, "item")} ${manualOpen === 1 ? "has" : "have"} no recommendation. Choose Bring over or Leave for ${manualOpen === 1 ? "it" : "each"}.`;
        const allPending = view.items.filter(i => tier(i) !== "info" && !choices[i.id]);
        accept.disabled = !allPending.some(i => i.recommend && (i.recommend === "leave" || i.carryable));
        for (const { button, value } of bulkChoices) button.disabled = !allPending.some(i => value === "leave" || i.carryable);
    }
    function redrawFocused(button: HTMLButtonElement) {
        const name = button.textContent;
        draw();
        const replacement = [...host.querySelectorAll("button")].find(b => b.textContent === name);
        if (replacement?.disabled) (apply.disabled ? status : apply).focus();
        else replacement?.focus();
    }
    function draw() {
        groups.replaceChildren();
        const matches = (i: CarryItem) => (!query || `${i.title} ${i.file} ${i.detail} ${i.folder ?? ""}`.toLowerCase().includes(query)) && (filter === "all" || (filter === "open" ? !choices[i.id] && tier(i) !== "info" : (choices[i.id] === filter || (filter === "leave" && tier(i) === "info"))));
        const row = (item: CarryItem) => {
            const li = el("li", "carry-item");
            if (tier(item) === "info") {
                li.append(el("strong", undefined, item.title), el("p", "field-hint", item.reason || item.why_not || "Stays in the rollback folder."));
                return li;
            }
            const field = el("fieldset", "carry-choice");
            field.append(el("legend", undefined, item.title));
            const category = ({ apache_directive: "Sites and Apache", apache_block: "Sites and Apache", php_setting: "PHP", database_setting: "Database", content: "Files", replaced_file: "Replaced files" })[item.kind];
            field.append(el("p", "field-hint", `${category} - ${item.folder ? item.folder + " - " : ""}${item.file}${item.recommend ? ` - Recommended: ${item.recommend === "carry" ? "bring over" : "leave"}` : " - No recommendation: choose Bring over or Leave."}${item.reason ? ` - ${item.reason}` : ""}`));
            if (item.detail) {
                const more = el("details", "carry-detail");
                more.append(el("summary", undefined, "What exactly"), el("pre", undefined, item.detail));
                field.append(more);
            }
            if (item.requires.length)
                field.append(el("p", "field-hint", `Also carries: ${item.requires.map(r => r.split("|").slice(1).join(" ")).join(", ")}`));
            if (item.problem)
                field.append(el("p", "field-hint carry-problem", `Not carried last time: ${item.problem}`));
            for (const value of ["carry", "leave"] as CarryChoice[]) {
                const wrapper = el("div", "radio-row"), input = el("input"), label = el("label", undefined, value === "carry" ? "Bring over" : "Leave");
                input.type = "radio";
                input.name = `${options.idPrefix}-${item.id}`;
                input.value = value;
                input.checked = choices[item.id] === value;
                input.disabled = value === "carry" && !item.carryable;
                input.id = `${options.idPrefix}-${encodeURIComponent(item.id)}-${value}`;
                label.htmlFor = input.id;
                wrapper.append(input, label);
                field.append(wrapper);
                input.addEventListener("change", () => {
                    choices[item.id] = value;
                    if (filter !== "all") {
                        const before = [...groups.querySelectorAll<HTMLInputElement>(`input[type=radio][value=${value}]`)];
                        const position = before.indexOf(input);
                        draw();
                        refresh();
                        const after = [...groups.querySelectorAll<HTMLInputElement>(`input[type=radio][value=${value}]`)];
                        (after.find(node => node.id === input.id) ?? after[Math.min(position, after.length - 1)] ?? (apply.disabled ? status : apply)).focus();
                    } else refresh();
                });
            }
            li.append(field);
            return li;
        };
        const list = (container: HTMLElement, key: string, items: CarryItem[]) => {
            const shown = items.filter(matches);
            let limit = limits.get(key) ?? 100;
            const ul = el("ul", "difference-list carry-list");
            shown.slice(0, limit).forEach(i => ul.append(row(i)));
            container.append(ul);
            if (shown.length > limit) {
                const more = el("button", "secondary", "Show 100 more");
                more.type = "button";
                container.append(more);
                more.addEventListener("click", () => { limit += 100; limits.set(key, limit); const start = ul.children.length; shown.slice(start, start + 100).forEach(i => ul.append(row(i))); if (shown.length <= limit)
                    more.textContent = "All items shown"; });
            }
        };
        const section = (key: string, title: string, items: CarryItem[]) => {
            if (!items.length && !(key === "decide" && messages !== undefined))
                return;
            const d = el("details", "difference-group");
            d.open = open.has(key) || !!query || filter !== "all";
            const heading = el("summary");
            heading.append(el("h3", undefined, `${title} (${items.length + (key === "decide" && messages !== undefined ? 1 : 0)})`));
            d.append(heading);
            const body = el("div");
            d.append(body);
            groups.append(d);
            const populate = () => {
                if (body.childNodes.length || !d.open)
                    return;
                if (key === "decide" && messages !== undefined) {
                    const field = el("fieldset", "carry-choice");
                    field.append(el("legend", undefined, "Mailpit messages"));
                    const label = el("label", undefined, "Carry Mailpit's messages");
                    const input = el("input");
                    input.type = "checkbox";
                    input.id = `${options.idPrefix}-carry-mailpit-messages`;
                    input.checked = messages;
                    label.htmlFor = input.id;
                    const checkbox = el("div", "checkbox-row");
                    checkbox.append(input, label);
                    field.append(checkbox, el("p", "field-hint", "Stop Mailpit before applying this choice. Otherwise its messages stay in the rollback folder."));
                    input.addEventListener("change", () => { messages = input.checked; refresh(); });
                    body.append(field);
                }
                if (key === "routine") {
                    for (const [name, members] of folders) {
                        if ((query || filter !== "all") && !members.some(matches))
                            continue;
                        const folder = el("details", "difference-group");
                        const fk = `folder:${name}`;
                        folder.open = open.has(fk) || !!query || filter !== "all";
                        folder.append(el("summary", undefined, `${name} (${members.length})`));
                        const content = el("div");
                        folder.append(content);
                        body.append(folder);
                        const populateFolder = () => { if (!folder.open || content.childNodes.length)
                            return; const accept = el("button", "secondary", `Accept recommendations for ${name}`); accept.type = "button"; accept.addEventListener("click", () => { accepted.add(name); for (const i of members)
                            if (!choices[i.id] && i.recommend)
                                choices[i.id] = i.recommend; refresh(); redrawFocused(accept); }); content.append(accept); for (const value of ["carry", "leave"] as CarryChoice[]) {
                            const b = el("button", "secondary", `${value === "carry" ? "Bring over" : "Leave"} ${name}`);
                            b.type = "button";
                            b.addEventListener("click", () => { for (const i of members)
                                if (value === "leave" || i.carryable)
                                    choices[i.id] = value; refresh(); redrawFocused(b); });
                            content.append(b);
                        } list(content, fk, members); };
                        folder.addEventListener("toggle", () => { if (folder.open)
                            open.add(fk);
                        else { open.delete(fk); content.replaceChildren(); }
                        populateFolder(); });
                        populateFolder();
                    }
                }
                else
                    list(body, key, items);
            };
            d.addEventListener("toggle", () => { if (d.open)
                open.add(key);
            else { open.delete(key); body.replaceChildren(); }
            populate(); });
            populate();
        };
        if (query || filter !== "all") {
            const results = el("section");
            results.append(el("h3", undefined, `Search and filter results (${view.items.filter(matches).length})`));
            list(results, "results", view.items);
            groups.append(results);
            return;
        }
        if (!view.items.length && messages === undefined) groups.append(el("p", undefined, "Nothing from your current install is dropped by the upgrade."));
        section("decide", "Needs your decision", view.items.filter(i => tier(i) === "decide"));
        section("routine", "Routine: old vendor files", view.items.filter(i => tier(i) === "routine"));
        section("info", "Stays in the rollback folder", view.items.filter(i => tier(i) === "info"));
    }
    search.addEventListener("input", () => { query = search.value.trim().toLowerCase(); limits.clear(); draw(); });
    select.addEventListener("change", () => { filter = select.value; limits.clear(); draw(); });
    apply.addEventListener("click", () => { void options.onApply({ ...choices }, messages, [...accepted]); });
    draw();
    refresh();
}
