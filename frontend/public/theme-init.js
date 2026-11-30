// Applies the stored or configured light/dark choice before the first paint,
// so a dark choice never flashes light while the app loads. A classic script
// in <head>, not a module: modules run after parsing. The rule is
// themeChoice in src/theme.ts; keep the two in step. The root Theme takes
// over once the app runs.
(function () {
  var choice = null;
  try {
    choice = window.localStorage.getItem('castle-theme');
  } catch (e) {
    // Storage refused: use the configured default.
  }
  if (choice !== 'system' && choice !== 'light' && choice !== 'dark') {
    var meta = document.querySelector('meta[name="castle-theme"]');
    choice = meta && meta.getAttribute('content');
  }
  if (choice === 'light' || choice === 'dark') {
    document.documentElement.setAttribute('data-theme', choice);
  }
})();
