import { createSignal } from 'solid-js'
import IconSearch from '~icons/lucide/search'
import IconX from '~icons/lucide/x'
import { Checkbox, IconButton, Input, Select, Textarea } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

export function FormsSection() {
  const { t } = useI18n()
  const [name, setName] = createSignal('')
  const [source, setSource] = createSignal('postgres')
  const [agreed, setAgreed] = createSignal(true)

  const sources = () => [
    { value: 'postgres', label: 'PostgreSQL', description: t('devUi.labels.optionNote') },
    { value: 'mysql', label: 'MySQL' },
    { value: 'long', label: t('devUi.labels.longOption') },
    { value: 'duckdb', label: 'DuckDB', disabled: true },
  ]

  return (
    <Section title={t('devUi.sections.forms')}>
      <Cell title={t('devUi.labels.inputStates')}>
        <Input
          label={t('devUi.labels.inputLabel')}
          placeholder={t('devUi.labels.inputPlaceholder')}
          description={t('devUi.labels.inputDesc')}
          value={name()}
          onChange={setName}
          required
          leadingIcon={<IconSearch class="size-4" />}
          trailingAction={
            <IconButton
              size="sm"
              variant="ghost"
              label={t('devUi.labels.clear')}
              onClick={() => setName('')}
              icon={<IconX class="size-3.5" aria-hidden="true" />}
            />
          }
          data-testid="dev-input"
        />
        <Input label={t('devUi.labels.longText')} defaultValue={t('devUi.labels.longValue')} />
        <Input
          label={t('devUi.labels.errorState')}
          defaultValue="db.example.invalid"
          error={t('devUi.labels.inputError')}
          monospace
        />
        <Input label={t('devUi.labels.readOnly')} defaultValue="reader" readOnly monospace />
        <Input label={t('devUi.labels.disabled')} defaultValue="reader" disabled monospace />
      </Cell>

      <Cell title={t('devUi.labels.selectStates')}>
        <Select
          label={t('devUi.labels.selectLabel')}
          value={source()}
          onChange={setSource}
          options={sources()}
          class="w-full"
          data-testid="dev-select"
        />
        <Select label={t('devUi.labels.noValue')} options={sources()} class="w-full" />
        <Select
          label={t('devUi.labels.errorState')}
          error={t('devUi.labels.selectError')}
          options={sources()}
          class="w-full"
        />
        <Select label={t('devUi.labels.loading')} loading options={[]} class="w-full" />
        <Select label={t('devUi.labels.disabled')} disabled options={sources()} class="w-full" />
      </Cell>

      <Cell title={t('devUi.labels.textareaStates')}>
        <Textarea
          label={t('devUi.labels.textareaLabel')}
          placeholder={t('devUi.labels.textareaPlaceholder')}
          rows={2}
        />
        <Textarea
          label={t('devUi.labels.errorState')}
          defaultValue={t('devUi.labels.monoSample')}
          error={t('devUi.labels.textareaError')}
          monospace
          rows={3}
        />
        <Textarea
          label={t('devUi.labels.disabled')}
          defaultValue={t('devUi.labels.interSample')}
          disabled
          rows={2}
        />
      </Cell>

      <Cell title={t('devUi.labels.checkboxStates')}>
        <Checkbox
          label={t('devUi.labels.checkboxLabel')}
          description={t('devUi.labels.checkboxDesc')}
          checked={agreed()}
          onChange={setAgreed}
          data-testid="dev-checkbox"
        />
        <Checkbox label={t('devUi.labels.unchecked')} />
        <Checkbox label={t('devUi.labels.indeterminate')} indeterminate />
        <Checkbox label={t('devUi.labels.errorState')} error={t('devUi.labels.checkboxError')} />
        <Checkbox label={t('devUi.labels.disabled')} disabled />
        <Checkbox label={t('devUi.labels.longValue')} />
      </Cell>
    </Section>
  )
}
