import { Match, Switch } from 'solid-js'
import IconColumns3 from '~icons/lucide/columns-3'
import IconDatabase from '~icons/lucide/database'
import IconFile from '~icons/lucide/file'
import IconFolder from '~icons/lucide/folder'
import IconTable2 from '~icons/lucide/table-2'
import type { TreeNodeKind } from './flattenTree'

const CLASSES = 'size-3.5 shrink-0 text-text-muted'

export function TreeNodeIcon(props: { kind?: TreeNodeKind | undefined }) {
  return (
    <Switch fallback={<IconFile class={CLASSES} aria-hidden="true" />}>
      <Match when={props.kind === 'source' || props.kind === 'database'}>
        <IconDatabase class="size-3.5 shrink-0 text-accent-fg" aria-hidden="true" />
      </Match>
      <Match when={props.kind === 'schema' || props.kind === 'folder'}>
        <IconFolder class={CLASSES} aria-hidden="true" />
      </Match>
      <Match when={props.kind === 'table'}>
        <IconTable2 class={CLASSES} aria-hidden="true" />
      </Match>
      <Match when={props.kind === 'column'}>
        <IconColumns3 class={CLASSES} aria-hidden="true" />
      </Match>
    </Switch>
  )
}
