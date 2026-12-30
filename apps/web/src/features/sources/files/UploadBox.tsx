import { Match, Show, Switch } from 'solid-js'
import IconCircleCheck from '~icons/lucide/circle-check'
import { translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Notice } from '../Notice'
import type { Upload, UploadState } from './createUpload'

type In<S extends UploadState['status']> = Extract<UploadState, { status: S }>

/** Chooses a file and shows how far it is. */
export function UploadBox(props: { upload: Upload; extensions: readonly string[] }) {
  const { t } = useI18n()
  const state = <S extends UploadState['status']>(status: S) => {
    const current = props.upload.state()
    return current.status === status ? (current as In<S>) : undefined
  }
  const accept = () => props.extensions.map((extension) => `.${extension}`).join(',')
  const percent = (current: In<'uploading'>) =>
    current.total === 0 ? 0 : Math.floor((current.stored / current.total) * 100)

  return (
    <div class="flex min-w-0 flex-col gap-3">
      <label class="flex min-w-0 flex-col gap-1.5">
        <span class="text-sm font-medium text-text">{t('sources.upload.choose')}</span>
        <input
          type="file"
          accept={accept() || undefined}
          class="w-full min-w-0 rounded-sm border border-border-strong bg-bg p-2 text-sm text-text file:mr-3 file:rounded-sm file:border file:border-border-strong file:bg-surface file:px-2.5 file:py-1 file:text-sm file:text-text"
          data-testid="source-file-input"
          onChange={(event) => {
            const file = event.currentTarget.files?.[0]
            // The same file can be chosen again after a failure.
            event.currentTarget.value = ''
            if (file) props.upload.start(file)
          }}
        />
        <Show when={props.extensions.length > 0}>
          <span class="text-xs text-text-muted">
            {t('sources.upload.kinds', { kinds: accept().replaceAll(',', ', ') })}
          </span>
        </Show>
      </label>

      <Switch>
        <Match when={state('uploading')}>
          {(current) => (
            <div class="flex flex-col items-start gap-2" data-testid="upload-progress">
              <p class="m-0 text-sm text-text break-all">
                {t('sources.upload.progress', {
                  name: current().name,
                  percent: String(percent(current())),
                })}
              </p>
              <progress
                class="h-2 w-full accent-accent"
                max={100}
                value={percent(current())}
                aria-label={t('sources.upload.progressLabel')}
              />
              <Button variant="secondary" size="sm" onClick={() => props.upload.cancel()}>
                {t('sources.upload.cancel')}
              </Button>
            </div>
          )}
        </Match>
        <Match when={state('done')}>
          {(current) => (
            <p
              role="status"
              class="m-0 flex items-center gap-2 text-sm text-text break-all"
              data-testid="upload-done"
            >
              <IconCircleCheck class="size-4 shrink-0 text-status-ok" aria-hidden="true" />
              <span>{t('sources.upload.done', { name: current().name })}</span>
            </p>
          )}
        </Match>
        <Match when={state('refused')}>
          {(current) => (
            <Notice tone="err" title={t('sources.upload.refused')}>
              <p class="m-0">
                <Switch>
                  <Match when={current().reason === 'extension'}>
                    {t('errors.unsupported_format')}
                  </Match>
                  <Match when={current().reason === 'empty'}>{t('errors.file_empty')}</Match>
                  <Match when={current().reason === 'size'}>{t('errors.file_too_large')}</Match>
                </Switch>
              </p>
            </Notice>
          )}
        </Match>
        <Match when={state('failed')}>
          {(current) => (
            <Notice tone="err" title={t('sources.upload.failed', { name: current().name })}>
              <p class="m-0">{translateApiError(t, current().error)}</p>
              <Button variant="secondary" size="sm" onClick={() => props.upload.retry()}>
                {t('projects.retry')}
              </Button>
            </Notice>
          )}
        </Match>
      </Switch>
    </div>
  )
}
