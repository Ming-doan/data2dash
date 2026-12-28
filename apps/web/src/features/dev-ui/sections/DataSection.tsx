import { createMemo, createSignal } from 'solid-js'
import { Table, type TableColumn, type TableSort, Tree } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { DEMO_ROWS, DEMO_TREE, type DemoRow } from '../demoData'
import { Cell, Section } from '../Section'

const OPEN_NODES = ['postgres', 'public', 'orders']
const rowId = (row: DemoRow) => row.id

export function DataSection() {
  const { t } = useI18n()
  const [sort, setSort] = createSignal<TableSort | null>({ columnId: 'revenue', direction: 'desc' })
  const [selected, setSelected] = createSignal('orders')

  const columns = (): TableColumn<DemoRow>[] => [
    {
      id: 'region',
      header: t('devUi.labels.colRegion'),
      typeLabel: 'text',
      sortable: true,
      width: 220,
    },
    {
      id: 'orders',
      header: t('devUi.labels.colOrders'),
      typeLabel: 'int8',
      align: 'right',
      sortable: true,
      width: 130,
    },
    {
      id: 'revenue',
      header: t('devUi.labels.colRevenue'),
      typeLabel: 'numeric',
      align: 'right',
      sortable: true,
      width: 180,
    },
    { id: 'updated', header: t('devUi.labels.colUpdated'), typeLabel: 'timestamptz', width: 200 },
    { id: 'notes', header: t('devUi.labels.colNotes'), typeLabel: 'text', width: 260 },
  ]

  const rows = createMemo(() => {
    const current = sort()
    if (!current) return DEMO_ROWS
    const key = current.columnId as keyof DemoRow
    const factor = current.direction === 'asc' ? 1 : -1
    return [...DEMO_ROWS].sort(
      (a, b) => factor * String(a[key]).localeCompare(String(b[key]), 'vi', { numeric: true }),
    )
  })

  return (
    <Section title={t('devUi.sections.data')}>
      <Cell title={t('devUi.labels.tableData')} wide>
        <Table<DemoRow>
          data-testid="dev-table"
          label={t('devUi.labels.tableData')}
          rows={rows()}
          columns={columns()}
          getRowId={rowId}
          sort={sort()}
          onSortChange={setSort}
          copyable
          maxHeight="16rem"
        />
      </Cell>
      <Cell title={t('devUi.labels.loading')}>
        <Table
          label={t('devUi.labels.loading')}
          rows={[]}
          getRowId={rowId}
          columns={columns()}
          loading
        />
      </Cell>
      <Cell title={t('devUi.labels.errorState')}>
        <Table
          label={t('devUi.labels.errorState')}
          rows={[]}
          getRowId={rowId}
          columns={columns()}
          error={t('devUi.labels.offline')}
        />
      </Cell>
      <Cell title={t('devUi.labels.emptyState')} wide>
        <Table
          label={t('devUi.labels.emptyState')}
          rows={[]}
          getRowId={rowId}
          columns={columns()}
        />
      </Cell>

      <Cell title={t('devUi.labels.treeData')}>
        <Tree
          data-testid="dev-tree"
          label={t('devUi.labels.treeData')}
          nodes={DEMO_TREE}
          defaultExpandedIds={OPEN_NODES}
          selectedId={selected()}
          onSelect={(node) => setSelected(node.id)}
          maxHeight="20rem"
        />
      </Cell>
      <Cell title={t('devUi.labels.treeStates')}>
        <Tree label={t('devUi.labels.loading')} nodes={[]} loading />
        <Tree
          label={t('devUi.labels.errorState')}
          nodes={DEMO_TREE.slice(0, 1)}
          error={t('devUi.labels.offline')}
        />
        <Tree label={t('devUi.labels.emptyState')} nodes={[]} />
      </Cell>
    </Section>
  )
}
