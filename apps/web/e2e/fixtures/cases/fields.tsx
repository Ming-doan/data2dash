import { createSignal } from 'solid-js'
import IconDownload from '~icons/lucide/download'
import {
  Button,
  EmptyState,
  IconButton,
  Input,
  Select,
  showToast,
  Textarea,
} from '../../../src/components'

/** Form values, field and link attributes, toasts, and how often slots are built. */
export function FieldsCase() {
  const [sent, setSent] = createSignal('')
  const [committed, setCommitted] = createSignal('')
  const [built, setBuilt] = createSignal(0)
  let port: HTMLInputElement | undefined

  const Counted = () => {
    queueMicrotask(() => setBuilt((count) => count + 1))
    return <span>slot</span>
  }

  return (
    <div style={{ padding: '16px', display: 'grid', gap: '16px', width: '400px' }}>
      <form
        data-testid="form"
        onSubmit={(event) => {
          event.preventDefault()
          setSent(JSON.stringify([...new FormData(event.currentTarget)]))
        }}
      >
        <Select
          name="role"
          label="Role"
          defaultValue="b"
          options={[
            { value: 'a', label: 'Admin' },
            { value: 'b', label: 'Viewer' },
          ]}
        />
        <Select
          name="team"
          label="Team"
          required
          data-testid="team"
          options={[{ value: 'x', label: 'X' }]}
        />
        <button type="submit" formnovalidate>
          Send
        </button>
      </form>
      <output data-testid="sent">{sent()}</output>

      <Input
        id="port"
        label="Port"
        type="number"
        min={1}
        max={65535}
        ref={(el) => {
          port = el
        }}
        onKeyDown={(event) => {
          if (event.key === 'Enter') setCommitted((event.target as HTMLInputElement).value)
        }}
      />
      <output data-testid="committed">{committed()}</output>
      <Button onClick={() => port?.focus()}>Focus port</Button>
      <Input label="From" type="date" />
      <Input label="Code" maxlength={4} inputmode="numeric" />
      <Textarea id="notes" label="Notes" />

      <Button href="https://example.com/docs" target="_blank">
        New tab
      </Button>
      <Button href="data:text/csv,a" download="result.csv">
        Get CSV
      </Button>
      <Button href="/api/v1" rel="external">
        Server page
      </Button>
      <IconButton
        label="Download"
        icon={<IconDownload />}
        href="https://example.com/file"
        target="_blank"
      />

      {['err', 'err', 'err', 'ok'].map((variant, index) => (
        <Button
          onClick={() =>
            showToast({ title: `Message ${index + 1}`, variant: variant as 'err' | 'ok' })
          }
        >
          {`Toast ${index + 1}`}
        </Button>
      ))}

      <EmptyState title="Slots" icon={<Counted />} action={<Counted />} />
      <output data-testid="built">{built()}</output>
    </div>
  )
}
