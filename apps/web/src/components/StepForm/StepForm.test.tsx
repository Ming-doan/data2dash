import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { StepForm } from './StepForm'

describe('StepForm', () => {
  it('navigates between steps, gates linear validation, and triggers onComplete', () => {
    const onComplete = vi.fn()
    const [step, setStep] = createSignal(0)
    const [validStep1, setValidStep1] = createSignal(false)
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <I18nProvider>
          <StepForm
            step={step()}
            onStepChange={setStep}
            onComplete={onComplete}
            steps={[
              {
                id: 'details',
                title: 'Details',
                isValid: () => validStep1(),
                content: () => <div>Step 1 content</div>,
              },
              {
                id: 'test',
                title: 'Test connection',
                content: () => <div>Step 2 content</div>,
              },
            ]}
          />
        </I18nProvider>
      ),
      container,
    )

    try {
      flush()
      expect(container.textContent).toContain('Step 1 content')
      const nextBtn = container.querySelector('[data-testid="stepform-next"]') as HTMLButtonElement
      expect(nextBtn.disabled).toBe(true)

      setValidStep1(true)
      flush()
      expect(nextBtn.disabled).toBe(false)
      nextBtn.click()
      flush()

      expect(step()).toBe(1)
      expect(container.textContent).toContain('Step 2 content')

      const finishBtn = container.querySelector(
        '[data-testid="stepform-finish"]',
      ) as HTMLButtonElement
      finishBtn.click()
      expect(onComplete).toHaveBeenCalledTimes(1)
    } finally {
      dispose()
    }
  })
})
