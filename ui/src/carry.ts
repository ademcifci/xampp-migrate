// "Settings and files that won't carry over": one decision per item, shared by
// the automatic upgrade and (later) the cutover wizard. For each thing the new
// install would drop (an enabled PHP extension, a site's Alias, a charset in
// my.ini, a certificate folder, php7/) the person chooses to carry it into the
// new install or to handle it themselves. The library does the carrying; this
// only shows what there is and what was chosen.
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
};

export type CarryView = { items: CarryItem[]; unsettled: number; needs_rebuild?: boolean; needs_restart?: boolean; carry_mailpit_messages?: boolean | null };

export type CarryChoice = "carry" | "leave";

type Group = { title: string; note: string; kinds: CarryItem["kind"][] };

const GROUPS: Group[] = [
  {
    title: "Sites and Apache settings",
    note: "Aliases, virtual hosts, modules and includes from your Apache files. Carrying one adds it to the new file.",
    kinds: ["apache_directive", "apache_block"],
  },
  {
    title: "PHP settings and extensions",
    note: "Extensions you enabled and settings you changed in php.ini.",
    kinds: ["php_setting"],
  },
  {
    title: "Database settings",
    note: "Options from your my.ini, such as the character set. Only well-known options can be carried safely.",
    kinds: ["database_setting"],
  },
  {
    title: "Your own files and folders",
    note: "Copied from your current install as they are now. Anything you leave stays in the rollback folder.",
    kinds: ["content"],
  },
  {
    title: "Files where you'd keep your copy",
    note: "Both installs have these and yours differs. The new version's copy is usually the better choice.",
    kinds: ["replaced_file"],
  },
];

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/**
 * Draws the decisions into `host`. `onApply` receives a choice for every
 * item and is expected to save it, rebuild and redraw; it isn't called until
 * every item has one.
 */
export function renderCarryPanel(
  host: HTMLElement,
  view: CarryView,
  options: { idPrefix: string; onApply: (choices: Record<string, CarryChoice>, carryMailpitMessages?: boolean) => Promise<void>; onDirty?: (dirty: boolean) => void },
) {
  host.replaceChildren();
  const prefix = options.idPrefix;
  let messages: HTMLInputElement | undefined;
  if (view.carry_mailpit_messages != null) {
    const row = el("div", "checkbox-row");
    messages = el("input");
    messages.type = "checkbox";
    messages.id = `${prefix}-carry-mailpit-messages`;
    messages.checked = view.carry_mailpit_messages;
    const label = el("label", undefined, "Carry Mailpit's messages");
    label.htmlFor = messages.id;
    row.append(messages, label);
    host.append(row, el("p", "field-hint", "Stop Mailpit before applying this choice. Otherwise its messages stay in the rollback folder."));
  }
  if (!view.items.length && !messages) {
    host.appendChild(el("p", undefined, "Nothing from your current install is dropped by the upgrade."));
    options.onDirty?.(false);
    return;
  }

  const lead = el(
    "p",
    undefined,
    `${plural(view.items.length, "thing")} in your current install would not be in the new one. ` +
      "For each, choose to carry it into the new install, or to leave it and handle it yourself afterwards.",
  );
  if (view.items.length) host.appendChild(lead);

  const status = el("p", "result-line");
  status.id = `${prefix}-carry-status`;
  status.setAttribute("role", "status");

  const radios: { item: CarryItem; carry: HTMLInputElement; leave: HTMLInputElement }[] = [];

  const quick = el("div", "action-row");
  const carryAll = el("button", "secondary", "Carry everything that can be carried");
  carryAll.type = "button";
  const leaveRest = el("button", "secondary", "Leave everything that can't");
  leaveRest.type = "button";
  quick.append(carryAll, leaveRest);
  if (view.items.length) host.appendChild(quick);

  let index = 0;
  for (const group of GROUPS) {
    const items = view.items.filter((i) => group.kinds.includes(i.kind));
    if (!items.length) continue;
    const details = el("details", "difference-group");
    details.open = true;
    details.appendChild(el("summary", undefined, `${group.title} (${items.length})`));
    details.appendChild(el("p", undefined, group.note));
    const list = el("ul", "difference-list carry-list");
    for (const item of items) {
      const li = el("li", "carry-item");
      const name = `${prefix}-carry-${index++}`;
      const fieldset = el("fieldset", "carry-choice");
      fieldset.appendChild(el("legend", undefined, item.title));
      if (item.detail) {
        const more = el("details", "carry-detail");
        more.appendChild(el("summary", undefined, "What exactly"));
        more.appendChild(el("pre", undefined, item.detail));
        fieldset.appendChild(more);
      }
      if (item.requires.length) {
        fieldset.appendChild(el("p", "field-hint", `Also carries: ${item.requires.map((r) => r.split("|").slice(1).join(" ")).join(", ")}`));
      }
      if (!item.carryable && item.why_not) {
        fieldset.appendChild(el("p", "field-hint", `Can't be carried: ${item.why_not}`));
      }
      if (item.problem) {
        fieldset.appendChild(el("p", "field-hint carry-problem", `Not carried last time: ${item.problem}`));
      }
      const option = (value: CarryChoice, label: string, disabled: boolean) => {
        const row = el("div", "radio-row");
        const input = el("input");
        input.type = "radio";
        input.name = name;
        input.value = value;
        input.id = `${name}-${value}`;
        input.disabled = disabled;
        const lab = el("label", undefined, label);
        lab.htmlFor = input.id;
        row.append(input, lab);
        fieldset.appendChild(row);
        return input;
      };
      const carry = option("carry", "Carry into the new install", !item.carryable);
      const leave = option("leave", "Leave it, I'll handle it myself", false);
      if (item.state === "carried" || item.state === "not_applied") carry.checked = item.carryable;
      if (item.state === "left") leave.checked = true;
      radios.push({ item, carry, leave });
      li.appendChild(fieldset);
      list.appendChild(li);
    }
    details.appendChild(list);
    host.appendChild(details);
  }

  const apply = el("button", "primary-action", "Apply my choices");
  apply.type = "button";
  const actions = el("div", "action-row");
  actions.appendChild(apply);
  host.append(actions, status);

  const undecided = () => radios.filter((r) => !r.carry.checked && !r.leave.checked).length;
  const changed = () =>
    messages?.checked !== (view.carry_mailpit_messages ?? undefined) || radios.some(
      (r) =>
        (r.carry.checked && r.item.state !== "carried") ||
        (r.leave.checked && r.item.state !== "left") ||
        r.item.state === "not_applied",
    );
  const refresh = () => {
    const left = undecided();
    apply.disabled = left > 0 || !changed();
    options.onDirty?.(changed());
    status.textContent =
      left > 0
        ? `${plural(left, "item")} still ${left === 1 ? "needs" : "need"} a choice.`
        : changed()
          ? "Every item has a choice. Apply them to rebuild the new install with your choices."
          : "Your choices are applied.";
  };
  messages?.addEventListener("change", refresh);
  for (const r of radios) {
    r.carry.addEventListener("change", refresh);
    r.leave.addEventListener("change", refresh);
  }
  carryAll.addEventListener("click", () => {
    for (const r of radios) if (r.item.carryable) r.carry.checked = true;
    refresh();
  });
  leaveRest.addEventListener("click", () => {
    for (const r of radios) if (!r.item.carryable) r.leave.checked = true;
    refresh();
  });
  apply.addEventListener("click", () => {
    const choices: Record<string, CarryChoice> = {};
    for (const r of radios) choices[r.item.id] = r.carry.checked ? "carry" : "leave";
    void options.onApply(choices, messages?.checked);
  });
  refresh();
}
