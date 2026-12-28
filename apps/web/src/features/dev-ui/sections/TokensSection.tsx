import { For } from 'solid-js'
import { Logo } from '../../../components'
import { CHART_COLOR_COUNT, chartColorVar } from '../../../design/chartPalette'
import { seedGradient } from '../../../design/seedGradient'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

const COLOR_TOKENS = [
  'bg',
  'surface',
  'surface-hover',
  'surface-active',
  'border',
  'border-strong',
  'text',
  'text-muted',
  'accent',
  'accent-fg',
  'accent-subtle',
  'status-ok',
  'status-warn',
  'status-err',
  'status-info',
]

const SEEDS = ['north-star', 'cohort-q4', 'vn-retail', 'ops-pulse']

const SERIES = Array.from({ length: CHART_COLOR_COUNT }, (_, index) => index)

export function TokensSection() {
  const { t } = useI18n()

  return (
    <Section title={t('devUi.sections.tokens')}>
      <Cell title={t('devUi.labels.colorTokens')} wide>
        <div class="d2d-grid w-full grid-cols-3 border border-border sm:grid-cols-5">
          <For each={COLOR_TOKENS}>
            {(name) => (
              <div>
                <div
                  class="h-10 border-b border-border"
                  style={{ 'background-color': `var(--d2d-${name})` }}
                />
                <div class="truncate px-2 py-1 font-mono text-2xs text-text">{name}</div>
              </div>
            )}
          </For>
        </div>
      </Cell>

      <Cell title={t('devUi.labels.chartPalette')}>
        <div class="d2d-grid w-full grid-cols-4 border border-border">
          <For each={SERIES}>
            {(index) => (
              <div>
                <div class="h-10" style={{ 'background-color': chartColorVar(index) }} />
                <div class="px-2 py-1 font-mono text-2xs text-text">{`chart-${index + 1}`}</div>
              </div>
            )}
          </For>
        </div>
      </Cell>

      <Cell title={t('devUi.labels.gradients')}>
        <div class="d2d-grid w-full grid-cols-2 border border-border">
          <For each={SEEDS}>
            {(seed) => (
              <div>
                <div class="h-14" style={{ 'background-image': seedGradient(seed) }} />
                <div class="truncate px-2 py-1 font-mono text-2xs text-text">{seed}</div>
              </div>
            )}
          </For>
        </div>
      </Cell>

      <Cell title={t('devUi.labels.typography')}>
        <p class="m-0 text-lg font-bold">{t('devUi.labels.interSample')}</p>
        <p class="m-0 text-sm">{t('devUi.labels.interSample')}</p>
        <pre class="m-0 w-full whitespace-pre-wrap rounded-sm border border-border bg-surface p-3 text-xs">
          {t('devUi.labels.monoSample')}
        </pre>
      </Cell>

      <Cell title={t('devUi.labels.logo')}>
        <Logo size={48} />
        <Logo size={28} showWordmark />
      </Cell>
    </Section>
  )
}
