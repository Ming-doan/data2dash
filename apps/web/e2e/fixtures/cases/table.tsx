import { createSignal } from 'solid-js'
import { Table, type TableColumn, type TableSort, Tree } from '../../../src/components'
import { expose } from '../expose'

interface Row {
  id: string
  cells: string[]
}

const ROWS: Row[] = Array.from({ length: 100 }, (_, row) => ({
  id: `r${row}`,
  cells: Array.from({ length: 12 }, (_, column) => `cell ${row}.${column}`),
}))

/** A large table with a row range, a slow sort, and a button inside a cell. */
export function TableCase() {
  const [range, setRange] = createSignal({ start: 0, end: 30 })
  const [sort, setSort] = createSignal<TableSort | null>(null)
  const [loading, setLoading] = createSignal(false)
  const [presses, setPresses] = createSignal(0)
  expose({
    middle: () => setRange({ start: 40, end: 60 }),
    all: () => setRange({ start: 0, end: 100 }),
    loaded: () => setLoading(false),
  })

  const columns: TableColumn<Row>[] = [
    {
      id: 'action',
      header: 'Action',
      typeLabel: 'button',
      renderCell: () => (
        <button type="button" onClick={() => setPresses((count) => count + 1)}>
          Run
        </button>
      ),
    },
    ...Array.from({ length: 12 }, (_, column) => ({
      id: `c${column}`,
      header: `Column ${column}`,
      typeLabel: 'text',
      sortable: true,
      accessor: (row: Row) => row.cells[column],
    })),
  ]

  return (
    <div style={{ padding: '16px', width: '600px' }}>
      <output data-testid="presses">{presses()}</output>
      <Table
        label="Large table"
        data-testid="large-table"
        rows={ROWS}
        getRowId={(row) => row.id}
        columns={columns}
        rowRange={range()}
        sort={sort()}
        onSortChange={(next) => {
          setSort(next)
          setLoading(true)
        }}
        loading={loading()}
        copyable
        maxHeight="300px"
      />
      <Table
        label="Failed table"
        data-testid="failed-table"
        rows={[]}
        getRowId={(row: Row) => row.id}
        columns={columns}
        error="It failed."
      />
      <Tree
        label="Small tree"
        data-testid="small-tree"
        nodes={[
          { id: 'a', label: 'A' },
          { id: 'b', label: 'B' },
        ]}
      />
    </div>
  )
}
