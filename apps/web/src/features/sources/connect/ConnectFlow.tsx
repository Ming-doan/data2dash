import { useNavigate } from '@solidjs/router'
import { createSignal, Show, untrack } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { StepForm } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { Runner } from '../../runners/api'
import { type Connector, type Envelope, getSource, saveSelection } from '../api'
import { connectorText } from '../connectorText'
import { sealSourceSecret } from '../crypto'
import { createUpload } from '../files/createUpload'
import { ConnectorForm } from '../form/ConnectorForm'
import { FileSource } from '../form/FileSource'
import { fileFields, typedFields } from '../form/fileFields'
import {
  buildConfig,
  buildSecrets,
  fieldIssue,
  initialValues,
  type Values,
  withoutSecrets,
} from '../form/formModel'
import { NameField, nameAllowed } from '../NameField'
import { OAuthConnectionPanel } from '../oauth/OAuthConnectionPanel'
import { ReadOnlySql } from '../ReadOnlySql'
import { freeName } from '../sourceName'
import { Warnings } from '../Warnings'
import { createSaved } from './createSaved'
import { createTest, type Prepared } from './createTest'
import { DiscoveryPanel } from './DiscoveryPanel'
import { TestPanel } from './TestPanel'
import { chosenCount, selectionOf } from './tablesModel'

const DETAILS = 0
const TEST = 1
const TABLES = 2

/**
 * Details, test, tables, finish: for every connector that reads its data where it is. The state is
 * here, so that a step back keeps what was typed, except passwords.
 */
export function ConnectFlow(props: {
  projectId: string
  connector: Connector
  runner: Runner | undefined
  takenNames: readonly string[]
  reconnectSourceId?: string | undefined
}) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const projectId = untrack(() => props.projectId)
  const connector = untrack(() => props.connector)
  const reconnectSourceId = untrack(() => props.reconnectSourceId)
  const files = fileFields(connector)
  const configFields = connector.fields.filter(
    (field) => field.key !== connector.connection_url?.field,
  )

  const [step, setStep] = createSignal(DETAILS)
  const [typed, setTyped] = createSignal<Values>(initialValues(configFields))
  const [urlText, setUrlText] = createSignal('')
  const [typedName, setName] = createSignal<string>()
  const [excluded, setExcluded] = createSignal<ReadonlySet<string>>(new Set())
  const [busy, setBusy] = createSignal(false)
  const [problem, setProblem] = createSignal<string>()
  const [oauthEnvelope, setOauthEnvelope] = createSignal<Envelope>()
  const [pickerToken, setPickerToken] = createSignal<string>()
  const [pickedName, setPickedName] = createSignal<string>()
  const upload = createUpload(projectId, files.extensions)
  const test = createTest(projectId)
  const saved = createSaved(projectId, reconnectSourceId)
  let prepared: Prepared | undefined

  if (reconnectSourceId) {
    void getSource(projectId, reconnectSourceId).then(
      (existing) => {
        setName(existing.name)
        setTyped((now) => {
          const next = { ...now }
          if (existing.config && typeof existing.config === 'object') {
            for (const [k, v] of Object.entries(existing.config as Record<string, unknown>)) {
              if (k in next) next[k] = typeof v === 'boolean' ? v : String(v ?? '')
            }
          }
          return next
        })
      },
      () => undefined,
    )
  }

  const values = (): Values => {
    const state = upload.state()
    if (!files.upload) return typed()
    return { ...typed(), [files.upload.key]: state.status === 'done' ? state.fileId : '' }
  }
  const connectorName = () =>
    connectorText(t, connector.display_name_key) ?? untrack(() => connector.kind)
  const name = () => typedName() ?? freeName(connectorName(), props.takenNames)

  const detailsValid = () => {
    const current = values()
    if (connector.oauth) {
      if (!oauthEnvelope()) return false
      return !typedFields(connector)
        .filter((field) => !field.secret)
        .some((field) => fieldIssue(field, current))
    }
    if (typedFields(connector).some((field) => fieldIssue(field, current))) return false
    if (!files.upload?.required && !files.importPath) return true
    return [files.upload, files.importPath].some((field) => field && current[field.key])
  }
  const testPassed = () => {
    const state = test.state()
    return state.status === 'done' && state.result.ok
  }
  const readyCatalog = () => {
    const catalog = saved.catalog()
    return catalog.status === 'ready' ? catalog : undefined
  }
  const tablesValid = () => {
    const catalog = readyCatalog()
    if (!catalog) return false
    return catalog.schemas.length === 0 || chosenCount(catalog.schemas, excluded()).chosen > 0
  }
  const warnings = () => {
    const state = test.state()
    const tested = state.status === 'done' ? state.result.warnings : []
    // The list of the tables can find more than the test.
    return [...tested, ...(step() > TEST ? (readyCatalog()?.source.warnings ?? []) : [])]
  }

  /** Runs `work`, shows why it failed, and keeps the buttons from a second click. */
  const attempt = async (work: () => Promise<void>) => {
    setBusy(true)
    setProblem(undefined)
    try {
      await work()
    } catch (error) {
      setProblem(translateApiError(t, error))
    } finally {
      setBusy(false)
    }
  }

  const startTest = async () => {
    const current = values()
    const config = buildConfig(configFields, current)
    const secrets = buildSecrets(configFields, current)
    const next: Prepared = { kind: connector.kind, config }
    if (connector.oauth) {
      const envelope = oauthEnvelope()
      if (!envelope) {
        setProblem(t('sources.oauth.connectRequired'))
        return
      }
      next.envelope = envelope
    } else if (Object.keys(secrets).length > 0) {
      const keys = props.runner?.keys
      if (!keys) {
        setProblem(t('sources.runnerNotReady'))
        return
      }
      setBusy(true)
      try {
        const sealed = await sealSourceSecret({
          keys,
          projectId,
          kind: connector.kind,
          fields: connector.fields,
          config,
          secrets,
        })
        next.envelope = sealed.envelope
      } catch {
        setProblem(t('sources.sealFailed'))
        return
      } finally {
        setBusy(false)
      }
    }
    prepared = next
    // From here on the password is only in the envelope.
    setTyped((now) => withoutSecrets(configFields, now))
    setProblem(undefined)
    setStep(TEST)
    void test.run(next)
  }

  const changeStep = (target: number) => {
    if (busy()) return
    const from = step()
    if (target < from) {
      setProblem(undefined)
      if (target === DETAILS) {
        prepared = undefined
        test.reset()
      }
      setStep(target)
    } else if (target === from + 1) {
      if (from === DETAILS && detailsValid()) void startTest()
      if (from === TEST && testPassed() && nameAllowed(name())) {
        const ready = prepared
        if (!ready) return
        void attempt(async () => {
          if (await saved.save(name().trim(), ready)) setExcluded(new Set<string>())
          setStep(TABLES)
        })
      }
      if (from === TABLES && tablesValid()) setStep(from + 1)
    }
  }

  const finish = () =>
    attempt(async () => {
      const id = saved.id()
      const catalog = readyCatalog()
      if (!id || !catalog) return
      const selection = selectionOf(catalog.schemas, excluded())
      if (selection) await saveSelection(projectId, id, selection)
      navigate(`/projects/${projectId}/sources`)
    })

  const fileSource = () => (
    <FileSource
      projectId={projectId}
      label={connectorText(t, files.upload?.label_key) ?? t('sources.upload.mode')}
      help={connectorText(t, files.upload?.help_key)}
      upload={upload}
      extensions={files.extensions}
      importKey={files.importPath?.key}
      importPath={String(typed()[files.importPath?.key ?? ''] ?? '')}
      onImportPath={(path) => setTyped((now) => ({ ...now, [files.importPath?.key ?? '']: path }))}
      onUseUpload={() => {
        if (files.importPath) setTyped((now) => ({ ...now, [files.importPath?.key ?? '']: '' }))
      }}
    />
  )

  const oauthPanel = () => {
    const oauth = connector.oauth
    if (!oauth) return undefined
    return (
      <OAuthConnectionPanel
        projectId={projectId}
        kind={connector.kind}
        provider={oauth.provider}
        needsPicker={oauth.picker}
        reconnectSourceId={reconnectSourceId}
        spreadsheetId={String(typed().spreadsheet_id ?? '')}
        pickedName={pickedName()}
        hasEnvelope={oauthEnvelope() !== undefined}
        pickerToken={pickerToken()}
        onAuthorized={({ envelope, pickerToken: token }) => {
          setOauthEnvelope(envelope)
          if (token) setPickerToken(token)
        }}
        onPicked={(sheet) => {
          setTyped((now) => ({ ...now, spreadsheet_id: sheet.id }))
          setPickedName(sheet.name)
          if (!typedName()) {
            setName(freeName(sheet.name, props.takenNames))
          }
        }}
      />
    )
  }

  const details = () => (
    <div class="flex min-w-0 flex-col gap-5">
      <ConnectorForm
        connector={connector}
        values={values()}
        onValues={(patch) => setTyped((now) => ({ ...now, ...patch }))}
        urlText={urlText()}
        onUrlText={setUrlText}
        oauthPanel={connector.oauth ? oauthPanel : undefined}
        fileSource={files.upload || files.importPath ? fileSource : undefined}
      />
      <Show when={connector.read_only_sql}>{(sql) => <ReadOnlySql sql={sql()} />}</Show>
      <Show when={!detailsValid()}>
        <p class="m-0 text-xs text-text-muted">{t('sources.form.incomplete')}</p>
      </Show>
    </div>
  )

  const testStep = () => (
    <div class="flex min-w-0 flex-col gap-4">
      <TestPanel
        state={test.state()}
        onCancel={test.cancel}
        onRetry={() => {
          if (prepared) void test.run(prepared)
        }}
      />
      <Show when={testPassed()}>
        <Warnings warnings={warnings()} />
        <NameField value={name()} onChange={setName} />
      </Show>
    </div>
  )

  const tablesStep = () => (
    <DiscoveryPanel
      catalog={saved.catalog()}
      excluded={excluded()}
      onExcluded={setExcluded}
      onRetry={() => void saved.again()}
    />
  )

  const finishStep = () => {
    const count = () => chosenCount(readyCatalog()?.schemas ?? [], excluded())
    return (
      <div class="flex min-w-0 flex-col gap-4" data-testid="source-finish">
        <dl class="m-0 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
          <dt class="text-text-muted">{t('sources.name.label')}</dt>
          <dd class="m-0 min-w-0 break-words text-text">{name()}</dd>
          <dt class="text-text-muted">{t('sources.finish.kind')}</dt>
          <dd class="m-0 text-text">{connectorName()}</dd>
          <dt class="text-text-muted">{t('sources.finish.tables')}</dt>
          <dd class="m-0 text-text">
            {t('sources.tables.ofTotal', {
              chosen: String(count().chosen),
              total: String(count().total),
            })}
          </dd>
        </dl>
        <Warnings warnings={warnings()} />
      </div>
    )
  }

  return (
    <StepForm
      step={step()}
      onStepChange={changeStep}
      onComplete={() => void finish()}
      submitting={busy()}
      error={problem()}
      finishLabel={t('sources.finish.button')}
      data-testid="connect-flow"
      steps={[
        {
          id: 'details',
          title: t('sources.steps.details'),
          isValid: detailsValid,
          content: details,
        },
        {
          id: 'test',
          title: t('sources.steps.test'),
          isValid: () => testPassed() && nameAllowed(name()),
          nextLabel: t('sources.steps.save'),
          content: testStep,
        },
        {
          id: 'tables',
          title: t('sources.steps.tables'),
          isValid: tablesValid,
          content: tablesStep,
        },
        { id: 'finish', title: t('sources.steps.finish'), content: finishStep },
      ]}
    />
  )
}
