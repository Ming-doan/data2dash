import { createSignal } from 'solid-js'
import {
  Menu,
  ScrollingTabStrip,
  Select,
  StepForm,
  Table,
  Tabs,
  Tree,
} from '../../../src/components'
import { expose } from '../expose'

/**
 * Every list component, with its data built again on each `refresh`: new arrays and new objects
 * with the same keys, as after a request.
 */
export function ListsCase() {
  const [version, setVersion] = createSignal(0)
  const [activeTab, setActiveTab] = createSignal('one')
  const [host, setHost] = createSignal('')
  expose({ refresh: () => setVersion((count) => count + 1) })

  const names = () => ['one', 'two', 'three'].map((id) => ({ id, name: `${id} ${version()}` }))

  return (
    <div style={{ padding: '16px', display: 'grid', gap: '16px' }}>
      <ScrollingTabStrip
        ariaLabel="Strip"
        data-testid="strip"
        activeId={activeTab()}
        onSelect={setActiveTab}
        tabs={names().map(({ id, name }) => ({ id, label: name }))}
      />
      <Tabs
        data-testid="tabs"
        items={names().map(({ id, name }) => ({
          value: id,
          label: id,
          badge: name,
          content: () => <input aria-label={`Notes of ${id}`} />,
        }))}
      />
      <StepForm
        data-testid="steps"
        steps={[
          {
            id: 'host',
            title: 'Host',
            description: host() || 'none',
            content: () => (
              <input aria-label="Host name" onInput={(event) => setHost(event.target.value)} />
            ),
          },
          { id: 'done', title: 'Done', content: () => <p>Done</p> },
        ]}
      />
      <Menu
        label="List menu"
        triggerTestId="list-menu"
        items={names().map(({ id, name }) => ({ id, label: name, onSelect: () => {} }))}
      />
      <Select
        label="List select"
        data-testid="list-select"
        options={names().map(({ id, name }) => ({ value: id, label: name }))}
      />
      <Table
        label="List table"
        data-testid="table"
        rows={names()}
        getRowId={(row) => row.id}
        columns={[{ id: 'name', header: `Name ${version()}`, sortable: true }]}
      />
      <Tree
        label="List tree"
        data-testid="tree"
        nodes={names().map(({ id, name }) => ({ id, label: name }))}
      />
    </div>
  )
}
