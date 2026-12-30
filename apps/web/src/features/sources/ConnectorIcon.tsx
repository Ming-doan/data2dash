import { Match, Switch } from 'solid-js'
import IconCloud from '~icons/lucide/cloud'
import IconDatabase from '~icons/lucide/database'
import IconFileSpreadsheet from '~icons/lucide/file-spreadsheet'
import IconPlug from '~icons/lucide/plug'
import type { Connector } from './api'

/** A neutral icon by the kind of source. The logos of the databases have their own brand rules. */
export function ConnectorIcon(props: { category: Connector['category'] | undefined }) {
  return (
    <span
      class="flex size-8 shrink-0 items-center justify-center rounded-sm border border-border bg-surface text-text-muted"
      aria-hidden="true"
    >
      <Switch fallback={<IconPlug class="size-4" />}>
        <Match when={props.category === 'database'}>
          <IconDatabase class="size-4" />
        </Match>
        <Match when={props.category === 'file'}>
          <IconFileSpreadsheet class="size-4" />
        </Match>
        <Match when={props.category === 'cloud'}>
          <IconCloud class="size-4" />
        </Match>
      </Switch>
    </span>
  )
}
