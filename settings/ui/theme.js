// The window's own appearance, set before the page draws so it never
// flashes the other one. "system" (no attribute) follows the desktop.
try {
  const theme = localStorage.getItem('theme');
  if (theme === 'light' || theme === 'dark') document.documentElement.dataset.theme = theme;
} catch {}
