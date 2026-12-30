import type { JSX } from '@solidjs/web'
import { createSignal, For, Match, Show, Switch, untrack } from 'solid-js'
import IconLock from '~icons/lucide/lock'
import { Button, Checkbox, Input, Select, Textarea } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { Connector, Field } from '../api'
import { connectorText } from '../connectorText'
import { ConnectionUrlBox } from './ConnectionUrlBox'
import { typedFields } from './fileFields'
import { fieldIssue, type Values, withDefaults } from './formModel'

const GROUPS = ['connection', 'authentication', 'tls', 'advanced'] as const

interface FormProps {
  connector: Connector
  values: Values
  onValues: (patch: Values) => void
}

function ConnectorField(props: FormProps & { field: Field }) {
  const { t } = useI18n()
  // An empty required field is no mistake before the user was there.
  const [left, setLeft] = createSignal(false)
  const key = untrack(() => props.field.key)
  const label = () => connectorText(t, props.field.label_key) ?? props.field.key
  const help = () => connectorText(t, props.field.help_key)
  const text = () => String(props.values[key] ?? '')
  const set = (value: string | boolean) => props.onValues({ [key]: value })

  const error = () => {
    const issue = fieldIssue(props.field, props.values)
    if (!issue || (issue.code === 'required' && !left())) return undefined
    switch (issue.code) {
      case 'required':
        return t('sources.form.required')
      case 'number':
        return t('sources.form.number')
      case 'pattern':
        return t('sources.form.pattern')
      case 'password':
        return t('sources.form.passwordInField')
      case 'min':
        return t('sources.form.min', { limit: String(issue.limit) })
      case 'max':
        return t('sources.form.max', { limit: String(issue.limit) })
      case 'max_length':
        return t('sources.form.maxLength', { limit: String(issue.limit) })
    }
  }

  return (
    <div class="min-w-0" onFocusOut={() => setLeft(true)} data-testid={`field-${key}`}>
      <Switch
        fallback={
          <Input
            label={label()}
            description={help()}
            error={error()}
            required={props.field.required}
            type={props.field.kind === 'password' || props.field.secret ? 'password' : 'text'}
            inputmode={props.field.kind === 'number' ? 'numeric' : undefined}
            placeholder={props.field.placeholder ?? undefined}
            // A password of a database must not become one that the browser offers on this site.
            autocomplete={props.field.secret ? 'new-password' : 'off'}
            value={text()}
            onChange={set}
          />
        }
      >
        <Match when={props.field.kind === 'boolean'}>
          <Checkbox
            label={label()}
            description={help()}
            checked={props.values[key] === true}
            onChange={set}
          />
        </Match>
        <Match when={props.field.kind === 'select'}>
          <Select
            label={label()}
            description={help()}
            error={error()}
            required={props.field.required}
            options={props.field.options.map((option) => ({
              value: option.value,
              label: connectorText(t, option.label_key) ?? option.value,
            }))}
            value={text()}
            onChange={set}
          />
        </Match>
        <Match when={props.field.kind === 'textarea'}>
          <Textarea
            label={label()}
            description={help()}
            error={error()}
            required={props.field.required}
            placeholder={props.field.placeholder ?? undefined}
            monospace
            value={text()}
            onChange={set}
          />
        </Match>
      </Switch>
    </div>
  )
}

/** The form of a connector, made only from what the connector says about itself. */
export function ConnectorForm(
  props: FormProps & {
    urlText: string
    onUrlText: (text: string) => void
    /** The choice of the file, for a connector that reads one. */
    fileSource?: (() => JSX.Element) | undefined
    /** OAuth connection and Picker controls, for a cloud OAuth connector. */
    oauthPanel?: (() => JSX.Element) | undefined
  },
) {
  const { t } = useI18n()
  const fields = () => {
    const all = typedFields(props.connector)
    if (!props.connector.oauth) return all
    return all.filter(
      (field) =>
        !field.secret && !(props.connector.oauth?.picker && field.key === 'spreadsheet_id'),
    )
  }
  const inGroup = (group: Field['group']) => fields().filter((field) => field.group === group)

  const groupTitle = (group: Field['group']) => {
    switch (group) {
      case 'connection':
        return t('sources.form.connection')
      case 'authentication':
        return t('sources.form.authentication')
      case 'tls':
        return t('sources.form.tls')
      case 'advanced':
        return t('sources.form.advanced')
    }
  }

  const groupFields = (group: Field['group']) => (
    <div class="grid gap-3 sm:grid-cols-2">
      <For each={inGroup(group)}>
        {(field) => (
          <div class={['min-w-0', field.kind === 'textarea' && 'sm:col-span-2']}>
            <ConnectorField
              connector={props.connector}
              values={props.values}
              onValues={props.onValues}
              field={field}
            />
          </div>
        )}
      </For>
    </div>
  )

  return (
    <div class="flex min-w-0 flex-col gap-5">
      <Show when={props.connector.presets.length > 0}>
        <fieldset class="m-0 min-w-0 border-0 p-0">
          <legend class="mb-1.5 p-0 text-sm font-medium text-text">
            {t('sources.form.presets')}
          </legend>
          <div class="flex flex-wrap gap-2">
            <For each={props.connector.presets}>
              {(preset) => (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => props.onValues(withDefaults(props.values, preset.defaults))}
                >
                  {connectorText(t, preset.label_key) ?? preset.id}
                </Button>
              )}
            </For>
          </div>
        </fieldset>
      </Show>

      <Show when={props.connector.connection_url}>
        {(url) => (
          <ConnectionUrlBox
            schemes={url().schemes}
            fields={fields()}
            text={props.urlText}
            onText={props.onUrlText}
            onParsed={({ values, password }) => {
              const secret = fields().find((field) => field.secret)
              props.onValues(
                secret && password !== undefined ? { ...values, [secret.key]: password } : values,
              )
            }}
          />
        )}
      </Show>

      {props.oauthPanel?.()}

      {props.fileSource?.()}

      <For each={GROUPS}>
        {(group) => (
          <Show when={inGroup(group).length > 0}>
            <Show
              when={group !== 'advanced'}
              fallback={
                <details class="rounded-sm border border-border">
                  <summary class="cursor-pointer px-3 py-2 text-sm font-semibold text-text">
                    {groupTitle(group)}
                  </summary>
                  <div class="border-t border-border p-3">{groupFields(group)}</div>
                </details>
              }
            >
              <fieldset class="m-0 min-w-0 border-0 p-0">
                <legend class="mb-2 p-0 text-sm font-semibold text-text">
                  {groupTitle(group)}
                </legend>
                {groupFields(group)}
              </fieldset>
            </Show>
          </Show>
        )}
      </For>

      <Show when={fields().some((field) => field.secret)}>
        <p class="m-0 flex items-start gap-2 text-sm text-text" data-testid="password-note">
          <IconLock class="mt-0.5 size-4 shrink-0 text-text-muted" aria-hidden="true" />
          <span>{t('sources.form.passwordStays')}</span>
        </p>
      </Show>
    </div>
  )
}
