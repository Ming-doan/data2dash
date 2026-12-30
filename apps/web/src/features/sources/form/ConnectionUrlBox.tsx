import { createSignal, Match, Show, Switch, untrack } from 'solid-js'
import { Input } from '../../../components'
import { useI18n } from '../../../i18n/context'
import type { Field } from '../api'
import {
  ConnectionUrlError,
  type ConnectionUrlErrorCode,
  type ParsedConnectionUrl,
  parseConnectionUrl,
  removePassword,
} from '../connectionUrl'

/**
 * A pasted address fills the form. It is read in the browser and sent nowhere, and its password
 * leaves this box for the password field.
 */
export function ConnectionUrlBox(props: {
  schemes: readonly string[]
  fields: readonly Field[]
  text: string
  onText: (text: string) => void
  onParsed: (parsed: ParsedConnectionUrl) => void
}) {
  const { t } = useI18n()
  const [problem, setProblem] = createSignal<ConnectionUrlErrorCode>()
  // What was read last. A field that the user changed after a paste stays changed.
  let read = untrack(() => props.text)

  const take = (raw: string) => {
    if (raw === read) return
    read = removePassword(raw)
    props.onText(read)
    if (raw.trim() === '') {
      setProblem(undefined)
      return
    }
    try {
      props.onParsed(parseConnectionUrl(raw, props.schemes, props.fields))
      setProblem(undefined)
    } catch (error) {
      setProblem(error instanceof ConnectionUrlError ? error.code : 'invalid_url')
    }
  }

  const listen = (input: HTMLInputElement) => {
    input.spellcheck = false
    input.addEventListener('paste', (event) => {
      const pasted = event.clipboardData?.getData('text')
      if (!pasted) return
      event.preventDefault()
      take(pasted)
    })
    input.addEventListener('blur', () => take(input.value))
  }

  return (
    <div class="flex min-w-0 flex-col gap-1.5">
      <Input
        label={t('sources.url.label')}
        description={t('sources.url.help', {
          scheme: `${untrack(() => props.schemes[0]) ?? ''}://`,
        })}
        value={props.text}
        onChange={(value) => props.onText(value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter') take((event.currentTarget as HTMLInputElement).value)
        }}
        ref={listen}
        autocomplete="off"
        monospace
        data-testid="connection-url"
      />
      <Show when={problem()}>
        <p role="alert" class="m-0 text-xs font-medium text-status-err">
          <Switch>
            <Match when={problem() === 'unsupported_scheme'}>
              {t('sources.url.scheme', {
                schemes: props.schemes.map((scheme) => `${scheme}://`).join(', '),
              })}
            </Match>
            <Match when={problem() === 'invalid_url'}>{t('sources.url.invalid')}</Match>
            <Match when={problem() === 'invalid_encoding'}>{t('sources.url.encoding')}</Match>
            <Match when={problem() === 'missing_host'}>{t('sources.url.host')}</Match>
            <Match when={problem() === 'multiple_hosts'}>{t('sources.url.hosts')}</Match>
            <Match when={problem() === 'invalid_port'}>{t('sources.url.port')}</Match>
            <Match when={problem() === 'missing_username'}>{t('sources.url.username')}</Match>
            <Match when={problem() === 'unsupported_tls_mode'}>{t('sources.url.tls')}</Match>
            <Match when={problem() === 'unsupported_query_param'}>{t('sources.url.param')}</Match>
          </Switch>
        </p>
      </Show>
    </div>
  )
}
