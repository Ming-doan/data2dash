/** The series colours of charts. Their values are the tokens `--d2d-chart-1` to `-8`. */
export const CHART_COLOR_COUNT = 8

export function chartColorVar(index: number): string {
  const slot = ((index % CHART_COLOR_COUNT) + CHART_COLOR_COUNT) % CHART_COLOR_COUNT
  return `var(--d2d-chart-${slot + 1})`
}
