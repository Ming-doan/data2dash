import { For, Show } from 'solid-js'
import { Button, Select } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { ReadOptions, SheetHead } from '../api'
import type { Layout } from './createLayout'
import { draftsAllowed } from './drafts'
import { ReadingStatus } from './ReadingStatus'
import { TableEditor } from './TableEditor'

type Encoding = NonNullable<ReadOptions['encoding']>

/** The detected tables with their layout, and how to correct them. */
export function LayoutStep(props: { layout: Layout; fallbackName: string }) {
  const { t } = useI18n()
  const layout = () => props.layout
  const sheetOf = (name: string | null): SheetHead | undefined =>
    layout()
      .preview()
      ?.sheets.find((sheet) => (sheet.name ?? null) === name)
  const emptySheets = () => {
    const used = new Set(
      layout()
        .drafts()
        .map((draft) => draft.sheet),
    )
    return (layout().preview()?.sheets ?? []).filter((sheet) => !used.has(sheet.name ?? null))
  }
  const busy = () => layout().reading().status === 'running'

  const delimiters = () => [
    { value: ',', label: t('sources.files.comma') },
    { value: ';', label: t('sources.files.semicolon') },
    { value: '\t', label: t('sources.files.tab') },
    { value: '|', label: t('sources.files.pipe') },
  ]
  const encodings = (): { value: Encoding; label: string }[] => [
    { value: 'utf8', label: t('sources.files.utf8') },
    { value: 'utf16_le', label: t('sources.files.utf16le') },
    { value: 'utf16_be', label: t('sources.files.utf16be') },
    { value: 'windows1258', label: t('sources.files.windows1258') },
  ]

  return (
    <div class="flex min-w-0 flex-col gap-4" data-testid="file-layout">
      <p class="m-0 text-sm text-text">{t('sources.files.help')}</p>
      {/* Only a text file has these. */}
      <Show when={layout().delimiter() !== null}>
        <div class="flex flex-wrap gap-3">
          <Select
            label={t('sources.files.delimiter')}
            options={delimiters()}
            value={layout().delimiter() ?? ','}
            onChange={(value) => {
              if (value !== layout().delimiter()) {
                void layout().detect(value, layout().encoding())
              }
            }}
            disabled={busy()}
            class="w-48"
          />
          <Select<Encoding>
            label={t('sources.files.encoding')}
            options={encodings()}
            value={layout().encoding() ?? 'utf8'}
            onChange={(value) => {
              if (value !== layout().encoding()) {
                void layout().detect(layout().delimiter(), value)
              }
            }}
            disabled={busy()}
            class="w-48"
          />
        </div>
      </Show>

      <ReadingStatus
        reading={layout().reading()}
        working={t('sources.files.reading')}
        onRetry={() => void layout().retry()}
      />

      <For each={layout().drafts()} keyed={(draft) => draft.id}>
        {(draft) => (
          <TableEditor
            draft={draft()}
            sheet={sheetOf(draft().sheet)}
            onChange={(patch) => layout().patch(draft().id, patch)}
          />
        )}
      </For>

      <Show when={layout().preview() && emptySheets().length > 0}>
        <div class="flex flex-wrap items-center gap-2">
          <For each={emptySheets()}>
            {(sheet) => (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => layout().add(sheet, props.fallbackName)}
              >
                {t('sources.files.addTable', { sheet: sheet.name ?? props.fallbackName })}
              </Button>
            )}
          </For>
        </div>
      </Show>

      <Show when={layout().preview() && !draftsAllowed(layout().drafts())}>
        <p role="alert" class="m-0 text-sm font-medium text-status-err">
          {t('sources.files.needTable')}
        </p>
      </Show>
      <Show when={layout().changed()}>
        <div class="flex flex-col items-start gap-1.5">
          <Button
            variant="secondary"
            size="sm"
            loading={busy()}
            disabled={!draftsAllowed(layout().drafts())}
            onClick={() => void layout().apply()}
          >
            {t('sources.files.readAgain')}
          </Button>
          <p class="m-0 text-xs text-text-muted">{t('sources.files.readAgainHelp')}</p>
        </div>
      </Show>
    </div>
  )
}
