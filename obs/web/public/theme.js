// theme before first paint (auto follows the OS); a file, not inline, so the page's CSP needs no
// 'unsafe-inline' for scripts
try { var t = localStorage.getItem('obs-theme'); if (t === 'light' || t === 'dark') document.documentElement.dataset.theme = t; } catch (e) {}
