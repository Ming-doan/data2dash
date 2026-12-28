import { createSignal } from 'solid-js'
import { Button, Input, SidePanel } from '../../../src/components'

/** A docked side panel next to an editor. */
export function PanelCase() {
  const [open, setOpen] = createSignal(false)

  return (
    <div style={{ display: 'flex', height: '100vh' }}>
      <div style={{ flex: '1', padding: '16px' }} data-testid="page">
        <Button onClick={() => setOpen((value) => !value)}>Queries</Button>
        <textarea aria-label="Editor" />
      </div>
      <SidePanel
        mode="docked"
        open={open()}
        onOpenChange={setOpen}
        title="Saved queries"
        data-testid="docked"
      >
        <Input label="Filter" />
      </SidePanel>
    </div>
  )
}
