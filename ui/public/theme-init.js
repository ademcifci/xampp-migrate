// Applies the saved theme before first paint; main.ts owns changing it.
try { var t = localStorage.getItem("xt-theme"); if (t === "light" || t === "dark") document.documentElement.dataset.theme = t; } catch (e) { /* no storage: follow the system */ }
