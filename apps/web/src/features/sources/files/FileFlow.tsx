import { useNavigate } from '@solidjs/router'
import { createSignal, For, Show, untrack } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { StepForm } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { type Connector, createSource } from '../api'
import { connectorText } from '../connectorText'
import { fileFields } from '../form/fileFields'
import { NameField, nameAllowed } from '../NameField'
import { freeName } from '../sourceName'
import { createLayout } from './createLayout'
import { createUpload } from './createUpload'
import { draftsAllowed } from './drafts'
import { LayoutStep } from './LayoutStep'
import { ReadingStatus } from './ReadingStatus'
import { UploadBox } from './UploadBox'

const FILE = 0
const TABLES = 1
const FINISH = 2

/** Upload, check the tables, finish: for a file that becomes a source. */
export function FileFlow(props: {
  projectId: string
  connector: Connector
  takenNames: readonly string[]
}) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const projectId = untrack(() => props.projectId)
  const connector = untrack(() => props.connector)
  const files = fileFields(connector)

  const [step, setStep] = createSignal(FILE)
  const [typedName, setName] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const [problem, setProblem] = createSignal<string>()
  const upload = createUpload(projectId, files.extensions)
  const layout = createLayout(projectId)
  // A second try to finish does not convert the same file again.
  let imported: string | undefined

  const uploaded = () => {
    const state = upload.state()
    return state.status === 'done' ? state : undefined
  }
  const connectorName = () =>
    connectorText(t, connector.display_name_key) ?? untrack(() => connector.kind)
  const fileName = () => uploaded()?.name.replace(/\.[^.]*$/, '') || connectorName()
  const name = () => typedName() ?? freeName(fileName(), props.takenNames)
  const tablesValid = () =>
    layout.preview() !== undefined &&
    layout.reading().status !== 'running' &&
    draftsAllowed(layout.drafts())

  const changeStep = (target: number) => {
    const from = step()
    if (busy()) return
    if (target < from) {
      setProblem(undefined)
      setStep(target)
      return
    }
    if (target !== from + 1) return
    if (from === FILE) {
      const file = uploaded()
      if (!file) return
      setStep(TABLES)
      // The same file keeps the corrections of the user.
      if (layout.opened() !== file.fileId || !layout.preview()) void layout.open(file.fileId)
    } else if (from === TABLES && tablesValid()) {
      if (!layout.changed()) {
        setStep(FINISH)
        return
      }
      setBusy(true)
      void layout.apply().then((clean) => {
        setBusy(false)
        if (clean) setStep(FINISH)
      })
    }
  }

  const finish = async () => {
    const file = uploaded()
    const key = files.upload?.key
    if (!file || !key) return
    setBusy(true)
    setProblem(undefined)
    try {
      const options = JSON.stringify([file.fileId, layout.options()])
      if (imported !== options) {
        if (!(await layout.importInto(file.fileId))) return
        imported = options
      }
      await createSource(projectId, {
        name: name().trim(),
        kind: connector.kind,
        config: { [key]: file.fileId },
      })
      navigate(`/projects/${projectId}/sources`)
    } catch (error) {
      setProblem(translateApiError(t, error))
    } finally {
      setBusy(false)
    }
  }

  const finishStep = () => (
    <div class="flex min-w-0 flex-col gap-4" data-testid="source-finish">
      <NameField value={name()} onChange={setName} />
      <div>
        <p class="m-0 text-sm font-medium text-text">{t('sources.finish.tables')}</p>
        <ul class="m-0 mt-1 pl-5 text-sm text-text">
          <For each={layout.drafts().filter((draft) => draft.included)}>
            {(draft) => <li class="break-all">{draft.name}</li>}
          </For>
        </ul>
      </div>
      <Show when={layout.reading().status !== 'done'}>
        <ReadingStatus reading={layout.reading()} working={t('sources.files.importing')} />
      </Show>
    </div>
  )

  return (
    <StepForm
      step={step()}
      onStepChange={changeStep}
      onComplete={() => void finish()}
      submitting={busy()}
      error={problem()}
      finishLabel={t('sources.finish.button')}
      data-testid="file-flow"
      steps={[
        {
          id: 'file',
          title: t('sources.steps.file'),
          isValid: () => uploaded() !== undefined,
          content: () => <UploadBox upload={upload} extensions={files.extensions} />,
        },
        {
          id: 'tables',
          title: t('sources.steps.tables'),
          isValid: tablesValid,
          content: () => <LayoutStep layout={layout} fallbackName={fileName()} />,
        },
        {
          id: 'finish',
          title: t('sources.steps.finish'),
          isValid: () => nameAllowed(name()),
          content: finishStep,
        },
      ]}
    />
  )
}
