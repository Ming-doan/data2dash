import { createSignal, Show, untrack } from 'solid-js'
import { useI18n } from '../../../i18n/context'
import type { Upload } from '../files/createUpload'
import { ImportFolder } from '../files/ImportFolder'
import { UploadBox } from '../files/UploadBox'

/** A file of a source: one that is uploaded now, or one in the import folder of the runner. */
export function FileSource(props: {
  projectId: string
  label: string
  help?: string | undefined
  upload: Upload
  extensions: readonly string[]
  /** Nothing when the connector cannot read the import folder. */
  importKey?: string | undefined
  importPath: string
  onImportPath: (path: string) => void
  /** The choice of the folder empties the upload, and the other way round. */
  onUseUpload: () => void
}) {
  const { t } = useI18n()
  const [mode, setMode] = createSignal<'upload' | 'import'>(
    untrack(() => (props.importPath ? 'import' : 'upload')),
  )

  return (
    <fieldset class="m-0 flex min-w-0 flex-col gap-3 border-0 p-0">
      <legend class="mb-2 p-0 text-sm font-semibold text-text">{props.label}</legend>
      <Show when={props.help}>
        <p class="m-0 text-xs text-text-muted">{props.help}</p>
      </Show>
      <Show when={props.importKey}>
        <div class="flex flex-wrap gap-4 text-sm text-text">
          <label class="flex cursor-pointer items-center gap-2">
            <input
              type="radio"
              name="file-mode"
              class="accent-accent"
              checked={mode() === 'upload'}
              onChange={() => {
                setMode('upload')
                props.onUseUpload()
              }}
            />
            {t('sources.upload.mode')}
          </label>
          <label class="flex cursor-pointer items-center gap-2">
            <input
              type="radio"
              name="file-mode"
              class="accent-accent"
              checked={mode() === 'import'}
              onChange={() => {
                setMode('import')
                props.upload.cancel()
              }}
            />
            {t('sources.import.mode')}
          </label>
        </div>
      </Show>
      <Show
        when={mode() === 'upload'}
        fallback={
          <ImportFolder
            projectId={props.projectId}
            value={props.importPath}
            onChange={props.onImportPath}
          />
        }
      >
        <UploadBox upload={props.upload} extensions={props.extensions} />
      </Show>
    </fieldset>
  )
}
