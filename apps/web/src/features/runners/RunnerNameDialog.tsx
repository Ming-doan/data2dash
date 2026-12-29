import { createEffect, createSignal } from 'solid-js'
import { translateApiError } from '../../api/errors'
import { Button, Dialog, Input } from '../../components'
import { useI18n } from '../../i18n/context'

export interface RunnerNameDialogProps {
  open: boolean
  title: string
  description: string
  confirmLabel: string
  initialName: string
  onOpenChange: (open: boolean) => void
  onSubmit: (name: string) => Promise<void>
}

const FORM_ID = 'runner-name-form'
const MAX_NAME_CHARS = 60

/** Asks for the name of a runner, to add one or to rename it. */
export function RunnerNameDialog(props: RunnerNameDialogProps) {
  const { t } = useI18n()
  const [name, setName] = createSignal('')
  const [submitting, setSubmitting] = createSignal(false)
  const [error, setError] = createSignal<string | undefined>(undefined)

  createEffect(
    () => props.open,
    (open) => {
      if (!open) return
      setName(props.initialName)
      setError(undefined)
      setSubmitting(false)
    },
  )

  const handleSubmit = async (event: SubmitEvent) => {
    event.preventDefault()
    if (submitting()) return
    const trimmed = name().trim()
    if (trimmed.length === 0 || [...trimmed].length > MAX_NAME_CHARS) {
      setError(t('errors.runner_name_invalid'))
      return
    }
    setSubmitting(true)
    setError(undefined)
    try {
      await props.onSubmit(trimmed)
      props.onOpenChange(false)
    } catch (err) {
      setError(translateApiError(t, err))
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog
      open={props.open}
      onOpenChange={props.onOpenChange}
      title={props.title}
      description={props.description}
      size="sm"
      data-testid="runner-name-dialog"
      footer={
        <>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => props.onOpenChange(false)}
            disabled={submitting()}
          >
            {t('runners.cancel')}
          </Button>
          <Button
            type="submit"
            form={FORM_ID}
            variant="primary"
            size="sm"
            loading={submitting()}
            data-testid="runner-name-submit"
          >
            {props.confirmLabel}
          </Button>
        </>
      }
    >
      <form id={FORM_ID} onSubmit={(event) => void handleSubmit(event)}>
        <Input
          label={t('runners.nameLabel')}
          value={name()}
          onChange={(next) => {
            setName(next)
            if (error()) setError(undefined)
          }}
          maxlength={MAX_NAME_CHARS}
          required
          autocomplete="off"
          error={error()}
          data-testid="runner-name-input"
        />
      </form>
    </Dialog>
  )
}
