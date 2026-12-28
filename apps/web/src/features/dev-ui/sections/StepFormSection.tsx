import { createSignal } from 'solid-js'
import { Input, StepForm, showToast } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

export function StepFormSection() {
  const { t } = useI18n()
  const [host, setHost] = createSignal('')

  const steps = () => [
    {
      id: 'details',
      title: t('devUi.labels.step1Title'),
      description: t('devUi.labels.step1Desc'),
      isValid: () => host() !== '',
      content: () => (
        <Input
          label={t('devUi.labels.host')}
          description={t('devUi.labels.hostHint')}
          value={host()}
          onChange={setHost}
          monospace
          required
          data-testid="dev-step-host"
        />
      ),
    },
    {
      id: 'test',
      title: t('devUi.labels.step2Title'),
      description: t('devUi.labels.step2Desc'),
      content: () => <p class="m-0">{t('devUi.labels.step2Body')}</p>,
    },
    {
      id: 'finish',
      title: t('devUi.labels.step3Title'),
      content: () => <p class="m-0">{t('devUi.labels.step3Body')}</p>,
    },
  ]

  return (
    <Section title={t('devUi.sections.stepForm')}>
      <Cell title={t('devUi.labels.stepLive')}>
        <StepForm
          class="w-full"
          steps={steps()}
          finishLabel={t('devUi.labels.stepFinish')}
          onComplete={() => showToast({ title: t('devUi.toasts.ok'), variant: 'ok' })}
        />
      </Cell>
      <Cell title={t('devUi.labels.stepError')}>
        <StepForm
          class="w-full"
          steps={steps()}
          defaultStep={2}
          submitting
          error={t('devUi.labels.stepErrorText')}
          finishLabel={t('devUi.labels.stepFinish')}
        />
      </Cell>
    </Section>
  )
}
