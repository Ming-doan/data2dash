export interface EChartsInstance {
  setOption: (option: Record<string, unknown>, notMerge?: boolean) => void
  resize: () => void
  dispose: () => void
}

export interface EChartsModule {
  init: (dom: HTMLElement) => EChartsInstance
}

let loaderPromise: Promise<EChartsModule> | null = null

/** Dynamically loads tree-shaken ECharts 6 so it never enters the initial JS bundle. */
export async function loadECharts(): Promise<EChartsModule> {
  if (!loaderPromise) {
    loaderPromise = (async () => {
      const [core, charts, components, renderers] = await Promise.all([
        import('echarts/core'),
        import('echarts/charts'),
        import('echarts/components'),
        import('echarts/renderers'),
      ])
      core.use([
        charts.LineChart,
        charts.BarChart,
        charts.PieChart,
        charts.ScatterChart,
        charts.HeatmapChart,
        components.GridComponent,
        components.TooltipComponent,
        components.LegendComponent,
        components.VisualMapComponent,
        renderers.CanvasRenderer,
      ])
      return core as unknown as EChartsModule
    })()
  }
  return loaderPromise
}
