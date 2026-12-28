import { For } from 'solid-js'
import IconPencil from '~icons/lucide/pencil'
import IconPlus from '~icons/lucide/plus'
import IconRefreshCw from '~icons/lucide/refresh-cw'
import IconTrash2 from '~icons/lucide/trash-2'
import { Button, type ButtonVariant, IconButton } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

const VARIANTS: readonly ButtonVariant[] = ['primary', 'secondary', 'ghost', 'danger']

export function ButtonsSection() {
  const { t } = useI18n()

  return (
    <Section title={t('devUi.sections.buttons')}>
      <Cell title={t('devUi.labels.buttonStates')} wide>
        <For each={VARIANTS}>
          {(variant) => (
            <div class="flex flex-wrap items-center gap-2">
              <span class="w-20 font-mono text-xs text-text-muted">{variant}</span>
              <Button variant={variant}>{t('devUi.labels.action')}</Button>
              <Button variant={variant} disabled>
                {t('devUi.labels.disabled')}
              </Button>
              <Button variant={variant} loading>
                {t('devUi.labels.loading')}
              </Button>
              <IconButton
                variant={variant}
                label={t('devUi.labels.iconAdd')}
                icon={<IconPlus class="size-4" aria-hidden="true" />}
              />
              <IconButton
                variant={variant}
                label={t('devUi.labels.iconDelete')}
                disabled
                icon={<IconTrash2 class="size-4" aria-hidden="true" />}
              />
              <IconButton
                variant={variant}
                label={t('devUi.labels.iconRefresh')}
                loading
                icon={<IconRefreshCw class="size-4" aria-hidden="true" />}
              />
            </div>
          )}
        </For>
      </Cell>

      <Cell title={t('devUi.labels.sizes')}>
        <div class="flex flex-wrap items-center gap-2">
          <Button size="sm">{t('devUi.labels.action')}</Button>
          <Button size="md">{t('devUi.labels.action')}</Button>
          <Button size="lg" leadingIcon={<IconPencil class="size-4" aria-hidden="true" />}>
            {t('devUi.labels.action')}
          </Button>
          <Button href="/dev/ui">{t('devUi.labels.linkButton')}</Button>
          <Button href="https://example.com" target="_blank">
            {t('devUi.labels.newTabButton')}
          </Button>
        </div>
      </Cell>

      <Cell title={t('devUi.labels.longText')}>
        <div class="w-full max-w-60">
          <Button fullWidth>{t('devUi.labels.longButton')}</Button>
        </div>
      </Cell>
    </Section>
  )
}
