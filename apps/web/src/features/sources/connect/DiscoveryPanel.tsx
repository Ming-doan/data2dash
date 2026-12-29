import { Match, Switch } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { Button } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { connectorFailure } from '../errorText'
import { Working } from '../LoadState'
import { Notice } from '../Notice'
import type { Catalog } from './createSaved'
import { TableChooser } from './TableChooser'

type ErrorCode = Parameters<typeof connectorFailure>[1]['code']

/** The tables to use, or how far the runner is with reading them. */
export function DiscoveryPanel(props: {
  catalog: Catalog
  excluded: ReadonlySet<string>
  onExcluded: (excluded: Set<string>) => void
  onRetry: () => void
}) {
  const { t } = useI18n()
  const ready = () => (props.catalog.status === 'ready' ? props.catalog : undefined)
  const reason = () => {
    const catalog = props.catalog
    if (catalog.status === 'request') return translateApiError(t, catalog.error)
    if (catalog.status !== 'failed') return ''
    // The server keeps only the code of a failed read.
    return connectorFailure(t, {
      code: (catalog.errorCode ?? 'internal') as ErrorCode,
      message: '',
      hint_key: null,
      position: null,
    }).fix
  }

  return (
    <div class="flex min-w-0 flex-col gap-3">
      <Switch>
        <Match when={props.catalog.status === 'reading'}>
          <Working text={t('sources.tables.reading')} />
        </Match>
        <Match when={ready()}>
          {(catalog) => (
            <>
              <p class="m-0 text-sm text-text">{t('sources.tables.help')}</p>
              <p class="m-0 text-sm text-text-muted">{t('sources.tables.rights')}</p>
              <Switch>
                <Match when={catalog().schemas.length === 0}>
                  <p class="m-0 text-sm text-text" data-testid="no-tables">
                    {t('sources.tables.empty')}
                  </p>
                </Match>
                <Match when={catalog().schemas.length > 0}>
                  <TableChooser
                    schemas={catalog().schemas}
                    excluded={props.excluded}
                    onExcluded={props.onExcluded}
                  />
                </Match>
              </Switch>
            </>
          )}
        </Match>
        <Match when={reason()}>
          <Notice tone="err" title={t('sources.tables.failed')} data-testid="tables-failed">
            <p class="m-0">{reason()}</p>
            <Button variant="secondary" size="sm" onClick={() => props.onRetry()}>
              {t('projects.retry')}
            </Button>
          </Notice>
        </Match>
      </Switch>
    </div>
  )
}
