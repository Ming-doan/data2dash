;(() => {
  const root = document.documentElement
  let preference = 'system'
  try {
    const stored = window.localStorage.getItem('d2d.theme')
    if (stored === 'light' || stored === 'dark' || stored === 'system') {
      preference = stored
    }
  } catch {
    // Ignore storage access errors in restricted contexts.
  }
  const resolved =
    preference === 'system'
      ? window.matchMedia?.('(prefers-color-scheme: dark)').matches
        ? 'dark'
        : 'light'
      : preference
  root.dataset.theme = resolved
  root.style.colorScheme = resolved
})()
