import { createSignal } from 'solid-js'
import { Dialog, Input, Menu, Select, SidePanel } from '../../../src/components'

/** Overlays opened from menus, and popups that open at the corner of the page. */
export function OverlaysCase() {
  const [overlay, setOverlay] = createSignal<'dialog' | 'panel'>()
  const [ran, setRan] = createSignal(0)
  const run = () => setRan((count) => count + 1)

  return (
    <div>
      <div style={{ position: 'absolute', top: '0', left: '0' }}>
        <Menu
          label="Corner"
          triggerTestId="corner-menu"
          items={[
            { id: 'first', label: 'First corner item', onSelect: run },
            { id: 'second', label: 'Second corner item', onSelect: run },
            { id: 'third', label: 'Third corner item', onSelect: run },
          ]}
        />
      </div>
      <div style={{ position: 'absolute', top: '0', left: '160px', width: '200px' }}>
        <Select
          label="Corner select"
          hideLabel
          data-testid="corner-select"
          onChange={run}
          options={[
            { value: 'a', label: 'Option A' },
            { value: 'b', label: 'Option B' },
          ]}
        />
      </div>
      <output data-testid="ran">{ran()}</output>

      <div style={{ padding: '200px' }}>
        <Menu
          label="Actions"
          triggerTestId="actions"
          items={[
            { id: 'rename', label: 'Rename', onSelect: () => setOverlay('dialog') },
            { id: 'details', label: 'Details', onSelect: () => setOverlay('panel') },
          ]}
        />
      </div>

      <Dialog
        open={overlay() === 'dialog'}
        onOpenChange={() => setOverlay(undefined)}
        title="Rename"
      >
        <Input label="New name" />
      </Dialog>
      <SidePanel
        open={overlay() === 'panel'}
        onOpenChange={() => setOverlay(undefined)}
        title="Details"
      >
        <Input label="Note" />
      </SidePanel>
    </div>
  )
}
