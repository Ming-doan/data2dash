import { Match, Switch } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { useI18n } from '../../../i18n/context'
import { fileErrorText } from '../fileErrorText'
import { Working } from '../LoadState'
import { Notice } from '../Notice'
import type { Reading } from './createReading'

export function ReadingStatus(props: { reading: Reading; working: string }) {
  const { t } = useI18n()
  const reason = () => {
    if (props.reading.status === 'refused') return fileErrorText(t, props.reading.error)
    if (props.reading.status === 'failed') return translateApiError(t, props.reading.error)
    return undefined
  }
  return (
    <Switch>
      <Match when={props.reading.status === 'running'}>
        <Working text={props.working} />
      </Match>
      <Match when={reason()}>
        <Notice tone="err" title={t('sources.files.failed')} data-testid="file-failed">
          <p class="m-0">{reason()}</p>
        </Notice>
      </Match>
    </Switch>
  )
}
