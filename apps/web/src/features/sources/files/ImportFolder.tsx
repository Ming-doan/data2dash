import { createMemo, createSignal, Errored, For, Loading, Show } from 'solid-js'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { listImportFiles } from '../api'
import { connectorText } from '../connectorText'
import { LoadError, PageLoading } from '../LoadState'
import { formatSize } from './formatSize'

/** The database files that are already on the machine of the runner, in `/data/import`. */
export function ImportFolder(props: {
  projectId: string
  value: string
  onChange: (path: string) => void
}) {
  const { t } = useI18n()
  const [reads, setReads] = createSignal(0)
  const answer = createMemo(async () => {
    reads()
    return listImportFiles(props.projectId)
  })
  const again = () => setReads((n) => n + 1)

  return (
    <Errored
      fallback={(error, reset) => (
        <LoadError
          error={error()}
          onRetry={() => {
            again()
            reset()
          }}
        />
      )}
    >
      <Loading fallback={<PageLoading />}>
        <div class="flex min-w-0 flex-col items-start gap-2" data-testid="import-folder">
          <Show
            when={!answer().folder_missing}
            fallback={<p class="m-0 text-sm text-text">{connectorText(t, answer().message_key)}</p>}
          >
            <Show
              when={answer().files.length > 0}
              fallback={<p class="m-0 text-sm text-text">{t('sources.import.empty')}</p>}
            >
              <fieldset class="m-0 w-full min-w-0 border-0 p-0">
                <legend class="mb-1.5 p-0 text-sm font-medium text-text">
                  {t('sources.import.choose')}
                </legend>
                <ul class="m-0 max-h-72 list-none overflow-y-auto rounded-sm border border-border p-0">
                  <For each={answer().files}>
                    {(file) => (
                      <li class="border-b border-border last:border-b-0">
                        <label class="flex cursor-pointer items-center gap-2.5 px-3 py-2 text-sm text-text hover:bg-surface-hover">
                          <input
                            type="radio"
                            name="import-file"
                            class="accent-accent"
                            checked={props.value === file.path}
                            onChange={() => props.onChange(file.path)}
                          />
                          <span class="min-w-0 flex-1 font-mono break-all">{file.path}</span>
                          <span class="shrink-0 text-xs text-text-muted">
                            {formatSize(file.size)}
                          </span>
                        </label>
                      </li>
                    )}
                  </For>
                </ul>
              </fieldset>
            </Show>
            <Show when={answer().truncated}>
              <p class="m-0 text-xs text-text-muted">{t('sources.import.truncated')}</p>
            </Show>
          </Show>
          <Button variant="secondary" size="sm" onClick={again}>
            {t('sources.import.reload')}
          </Button>
        </div>
      </Loading>
    </Errored>
  )
}
