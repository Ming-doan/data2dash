import './landing.css'

const THEME_STORAGE_KEY = 'd2d.theme'
const SLOGAN_INTERVAL_MS = 2600
const SVG_CHART_BASE_Y = 278
const SVG_CHART_MAX_HEIGHT = 112

function initThemeToggle(): void {
  const toggle = document.querySelector<HTMLButtonElement>('[data-theme-toggle]')
  if (!toggle) return

  const updateLabel = () => {
    const current = document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light'
    const label =
      current === 'dark' ? (toggle.dataset.labelToLight ?? '') : (toggle.dataset.labelToDark ?? '')
    const text =
      current === 'dark' ? (toggle.dataset.textDark ?? '') : (toggle.dataset.textLight ?? '')
    if (label) toggle.setAttribute('aria-label', label)
    const span = toggle.querySelector('[data-theme-text]')
    if (span && text) span.textContent = text
    toggle.setAttribute('aria-pressed', String(current === 'dark'))
  }

  updateLabel()

  toggle.addEventListener('click', () => {
    const current = document.documentElement.dataset.theme === 'dark' ? 'dark' : 'light'
    const next = current === 'dark' ? 'light' : 'dark'
    try {
      window.localStorage.setItem(THEME_STORAGE_KEY, next)
    } catch {
      // Ignore storage access errors in restricted contexts.
    }
    document.documentElement.dataset.theme = next
    document.documentElement.style.colorScheme = next
    updateLabel()
  })
}

function initSloganRotator(): void {
  const slot = document.querySelector<HTMLElement>('[data-slogan-rotator]')
  if (!slot) return
  const words = [...slot.querySelectorAll<HTMLElement>('[data-slogan-word]')]
  if (words.length < 2) return

  const motionQuery = window.matchMedia('(prefers-reduced-motion: reduce)')
  let activeIndex = 0
  let timer: number | null = null
  let isVisible = true

  const applyStatic = () => {
    if (timer !== null) {
      window.clearInterval(timer)
      timer = null
    }
    activeIndex = 0
    for (const [index, word] of words.entries()) {
      word.dataset.state = index === 0 ? 'active' : 'idle'
    }
    slot.dataset.motion = 'static'
  }

  const step = () => {
    if (motionQuery.matches || !isVisible || document.hidden) return
    const previousIndex = activeIndex
    activeIndex = (activeIndex + 1) % words.length
    for (const [index, word] of words.entries()) {
      if (index === activeIndex) {
        word.dataset.state = 'active'
      } else if (index === previousIndex) {
        word.dataset.state = 'exiting'
      } else {
        word.dataset.state = 'idle'
      }
    }
  }

  const sync = () => {
    if (motionQuery.matches) {
      applyStatic()
      return
    }
    slot.dataset.motion = 'animated'
    if (isVisible && !document.hidden) {
      if (timer === null) {
        timer = window.setInterval(step, SLOGAN_INTERVAL_MS)
      }
    } else if (timer !== null) {
      window.clearInterval(timer)
      timer = null
    }
  }

  const observer = new IntersectionObserver(
    (entries) => {
      const entry = entries[0]
      if (!entry) return
      isVisible = entry.isIntersecting
      sync()
    },
    { threshold: 0.05 },
  )
  observer.observe(slot)

  motionQuery.addEventListener('change', sync)
  document.addEventListener('visibilitychange', sync)
  sync()
}

function initFlowDiagram(): void {
  const root = document.querySelector<HTMLElement>('[data-flow-root]')
  const svg = document.querySelector<SVGSVGElement>('[data-flow-svg]')
  if (!root || !svg) return

  const buttons = [...root.querySelectorAll<HTMLButtonElement>('[data-source-btn]')]
  const svgSources = [...svg.querySelectorAll<SVGGElement>('[data-svg-source]')]
  const inPaths = [...svg.querySelectorAll<SVGPathElement>('[data-flow-in]')]
  const outPaths = [...svg.querySelectorAll<SVGPathElement>('[data-flow-out]')]
  const bars = [...svg.querySelectorAll<SVGRectElement>('[data-chart-bar]')]
  const barLabels = [...svg.querySelectorAll<SVGTextElement>('[data-chart-label]')]
  const questionEl = root.querySelector<HTMLElement>('[data-flow-question]')
  const sqlEl = root.querySelector<HTMLElement>('[data-flow-sql]')
  const svgQuestionEl = svg.querySelector<SVGTextElement>('[data-svg-question]')
  const svgMetricEl = svg.querySelector<SVGTextElement>('[data-svg-metric]')
  const statusEl = root.querySelector<HTMLElement>('[data-flow-status]')

  const selectSource = (sourceId: string) => {
    const activeButton = buttons.find((btn) => btn.dataset.sourceBtn === sourceId)
    if (!activeButton) return

    root.dataset.activeSource = sourceId
    svg.dataset.activeSource = sourceId

    for (const btn of buttons) {
      btn.setAttribute('aria-pressed', String(btn === activeButton))
    }
    for (const node of svgSources) {
      node.dataset.active = String(node.dataset.svgSource === sourceId)
    }
    for (const path of inPaths) {
      path.dataset.active = String(path.dataset.flowIn === sourceId)
    }
    for (const path of outPaths) {
      path.dataset.active = 'true'
    }

    const question = activeButton.dataset.question ?? ''
    const shortQuestion = activeButton.dataset.shortQuestion ?? question
    const sql = activeButton.dataset.sql ?? ''
    const metric = activeButton.dataset.metric ?? ''
    const values = (activeButton.dataset.bars ?? '')
      .split(',')
      .map((part) => Number.parseInt(part.trim(), 10))
      .filter((num) => Number.isFinite(num))
    const labels = (activeButton.dataset.barLabels ?? '').split(',')

    if (questionEl) questionEl.textContent = question
    if (sqlEl) sqlEl.textContent = sql
    if (svgQuestionEl) svgQuestionEl.textContent = shortQuestion
    if (svgMetricEl) svgMetricEl.textContent = metric

    for (const [index, bar] of bars.entries()) {
      const value = Math.max(12, Math.min(100, values[index] ?? 50))
      const height = Math.round((value / 100) * SVG_CHART_MAX_HEIGHT)
      const y = SVG_CHART_BASE_Y - height
      bar.setAttribute('height', String(height))
      bar.setAttribute('y', String(y))
    }
    for (const [index, labelEl] of barLabels.entries()) {
      const text = labels[index]?.trim()
      if (text) labelEl.textContent = text
    }
  }

  for (const btn of buttons) {
    btn.addEventListener('click', () => {
      if (btn.dataset.sourceBtn) selectSource(btn.dataset.sourceBtn)
    })
  }
  for (const node of svgSources) {
    node.addEventListener('click', () => {
      if (node.dataset.svgSource) selectSource(node.dataset.svgSource)
    })
  }

  const motionQuery = window.matchMedia('(prefers-reduced-motion: reduce)')
  let isVisible = true

  const updateAnimationState = () => {
    const running = isVisible && !motionQuery.matches && !document.hidden
    const state = running ? 'running' : 'paused'
    svg.dataset.animationState = state
    if (statusEl) {
      statusEl.textContent = running
        ? (statusEl.dataset.runningLabel ?? '')
        : (statusEl.dataset.pausedLabel ?? '')
    }
  }

  const observer = new IntersectionObserver(
    (entries) => {
      const entry = entries[0]
      if (!entry) return
      isVisible = entry.isIntersecting
      updateAnimationState()
    },
    { threshold: 0.05 },
  )
  observer.observe(root)

  motionQuery.addEventListener('change', updateAnimationState)
  document.addEventListener('visibilitychange', updateAnimationState)

  if (buttons[0]?.dataset.sourceBtn) {
    selectSource(buttons[0].dataset.sourceBtn)
  }
  updateAnimationState()
}

initThemeToggle()
initSloganRotator()
initFlowDiagram()
