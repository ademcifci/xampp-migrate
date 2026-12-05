(function () {
  const toggle = document.querySelector("[data-menu-toggle]");
  const nav = document.querySelector("[data-site-nav]");
  if (!toggle || !nav) return;

  const mobileQuery = window.matchMedia("(max-width: 48rem)");

  const firstNavLink = () => nav.querySelector("a");

  function syncNavHidden() {
    if (!mobileQuery.matches) {
      nav.removeAttribute("hidden");
      return;
    }
    if (nav.getAttribute("data-open") === "true") {
      nav.removeAttribute("hidden");
    } else {
      nav.setAttribute("hidden", "");
    }
  }

  function setMenuOpen(open) {
    nav.setAttribute("data-open", open ? "true" : "false");
    toggle.setAttribute("aria-expanded", open ? "true" : "false");
    syncNavHidden();
    if (open && mobileQuery.matches) {
      firstNavLink()?.focus();
    }
  }

  toggle.addEventListener("click", () => {
    const open = nav.getAttribute("data-open") === "true";
    setMenuOpen(!open);
    if (open) {
      toggle.focus();
    }
  });

  nav.addEventListener("click", (event) => {
    if (event.target instanceof HTMLAnchorElement) {
      setMenuOpen(false);
    }
  });

  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || nav.getAttribute("data-open") !== "true") return;
    event.preventDefault();
    setMenuOpen(false);
    toggle.focus();
  });

  nav.addEventListener("keydown", (event) => {
    if (event.key !== "Tab" || nav.getAttribute("data-open") !== "true" || !mobileQuery.matches) {
      return;
    }
    const links = [...nav.querySelectorAll("a")];
    const last = links[links.length - 1];
    if (event.shiftKey || event.target !== last) return;
    setMenuOpen(false);
  });

  mobileQuery.addEventListener("change", () => {
    if (!mobileQuery.matches) {
      setMenuOpen(false);
    } else {
      syncNavHidden();
    }
  });

  syncNavHidden();
})();