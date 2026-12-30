import { createEffect, createSignal, onSettled, Show } from 'solid-js'
import { useI18n } from '../../i18n/context'
import { type EChartsInstance, loadECharts } from './echartsLoader'
import {
  buildEChartsOption,
  type ChartSpec,
  type QueryColumnDto,
  readChartThemeColors,
} from './spec'

export interface EChartProps {
  spec: ChartSpec
  columns: readonly QueryColumnDto[]
  rows: readonly unknown[][]
}

/** One ECharts instance that lives exactly as long as its container. */
export function EChart(props: EChartProps) {
  const { t } = useI18n()
  const [state, setState] = createSignal<'loading' | 'ready' | 'error'>('loading')

  let containerRef: HTMLDivElement | undefined
  let instance: EChartsInstance | undefined
  let removed = false

  const draw = async (
    spec: ChartSpec,
    columns: readonly QueryColumnDto[],
    rows: readonly unknown[][],
  ) => {
    if (rows.length === 0) return
    try {
      const echarts = await loadECharts()
      if (removed || !containerRef) return
      instance ??= echarts.init(containerRef)
      const theme = readChartThemeColors(containerRef)
      instance.setOption(buildEChartsOption(spec, columns, rows, theme), true)
      setState('ready')
    } catch {
      setState('error')
    }
  }

  onSettled(() => {
    const observer =
      typeof ResizeObserver === 'undefined'
        ? undefined
        : new ResizeObserver(() => instance?.resize())
    if (containerRef) observer?.observe(containerRef)
    return () => {
      removed = true
      observer?.disconnect()
      instance?.dispose()
      instance = undefined
    }
  })

  createEffect(
    () => [props.spec, props.columns, props.rows] as const,
    ([spec, columns, rows]) => {
      void draw(spec, columns, rows)
    },
  )

  return (
    <div class="relative min-h-64 w-full">
      <div ref={containerRef} class="h-64 w-full" data-testid="echarts-container" />
      <Show when={state() === 'loading'}>
        <div class="absolute inset-0 flex items-center justify-center bg-surface text-xs text-text-muted">
          {t('charts.loading')}
        </div>
      </Show>
      <Show when={state() === 'error'}>
        <div class="absolute inset-0 flex items-center justify-center bg-surface text-xs text-status-err">
          {t('charts.error')}
        </div>
      </Show>
    </div>
  )
}
