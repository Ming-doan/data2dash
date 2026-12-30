import { Show } from 'solid-js'
import { useI18n } from '../../i18n/context'
import { type ChartSpec, formatCellValue, type QueryColumnDto } from './spec'

export interface NumberCardProps {
  spec: ChartSpec
  columns: readonly QueryColumnDto[]
  rows: readonly unknown[][]
  title?: string | null | undefined
}

export function NumberCard(props: NumberCardProps) {
  const { t } = useI18n()

  const resolved = () => {
    const firstRow = props.rows[0]
    if (!firstRow) return null
    const targetName = props.spec.value ?? props.spec.y?.[0] ?? props.columns[0]?.name
    const colIndex = targetName
      ? props.columns.findIndex((col) => col.name === targetName)
      : 0
    const idx = colIndex >= 0 ? colIndex : 0
    return {
      value: firstRow[idx],
      label: props.spec.title ?? props.title ?? props.columns[idx]?.name ?? '',
    }
  }

  return (
    <div
      class="flex flex-col justify-center rounded-sm border border-border bg-surface-elevated px-5 py-6"
      data-testid="number-card"
    >
      <Show
        when={resolved()}
        fallback={<p class="m-0 text-sm text-text-muted">{t('charts.empty')}</p>}
      >
        {(item) => (
          <>
            <Show when={item().label}>
              <p class="m-0 text-xs font-medium text-text-muted">{item().label}</p>
            </Show>
            <p class="m-0 mt-1 text-3xl font-bold tracking-tight text-text tabular-nums">
              {formatCellValue(item().value, props.spec.format)}
            </p>
          </>
        )}
      </Show>
    </div>
  )
}
