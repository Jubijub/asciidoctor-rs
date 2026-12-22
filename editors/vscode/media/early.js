// Before anything else of the page: notes what the security policy blocks and the stylesheets
// of the settings that don't load, for `preview.js` to tell.

"use strict";

window.previewProblems = { blocked: false, styles: [], changed: () => {} };

document.addEventListener("securitypolicyviolation", () => {
  window.previewProblems.blocked = true;
  window.previewProblems.changed();
});

// the errors of elements don't bubble
window.addEventListener(
  "error",
  (event) => {
    const { target } = event;
    if (target instanceof HTMLLinkElement && target.classList.contains("user-style")) {
      window.previewProblems.styles.push(target.dataset.source);
      window.previewProblems.changed();
    }
  },
  true,
);
