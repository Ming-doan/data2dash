import { createMemo, Match, Show, Switch } from 'solid-js'
import { useI18n } from '../../../i18n/context'
import { cellShape } from './cellText'

export function CellValue(props: { value: unknown; type: string; cut: boolean }) {
  const { t, locale } = useI18n()
  const shape = createMemo(() => cellShape(props.value, props.type))
  const size = (bytes: number) => bytes.toLocaleString(locale())

  return (
    <span class="flex min-w-0 items-center gap-1.5">
      <Switch>
        <Match when={shape().kind === 'null'}>
          <span class="rounded-sm border border-border px-1 text-2xs text-text-muted">
            {t('explore.cell.null')}
          </span>
        </Match>
        <Match when={shape().kind === 'empty'}>
          <span class="text-text-muted italic">{t('explore.cell.empty')}</span>
        </Match>
        <Match
          when={(() => {
            const found = shape()
            return found.kind === 'binary' ? found : undefined
          })()}
        >
          {(found) => (
            <span class="truncate text-text-muted italic">
              {props.cut
                ? t('explore.cell.binaryCut', { size: size(found().bytes) })
                : t('explore.cell.binary', { size: size(found().bytes) })}
            </span>
          )}
        </Match>
        <Match
          when={(() => {
            const found = shape()
            return found.kind === 'text' ? found : undefined
          })()}
        >
          {(found) => <span class="truncate whitespace-pre">{found().text}</span>}
        </Match>
      </Switch>
      <Show when={props.cut}>
        <span
          class="shrink-0 rounded-sm bg-status-warn-bg px-1 text-2xs font-semibold text-text"
          data-testid="cell-cut"
          title={t('explore.cell.cutLong')}
        >
          <span aria-hidden="true">{t('explore.cell.cut')}</span>
          <span class="sr-only">{t('explore.cell.cutLong')}</span>
        </span>
      </Show>
    </span>
  )
}
