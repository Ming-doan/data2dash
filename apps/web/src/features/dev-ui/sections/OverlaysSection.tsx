import { createSignal, For } from 'solid-js'
import { Button, Dialog, Input, SidePanel } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

const SAVED_QUERIES = ['daily_active_users', 'doanh_thu_theo_thang', 'cohort_retention_q4']

export function OverlaysSection() {
  const { t } = useI18n()
  const [dialogOpen, setDialogOpen] = createSignal(false)
  const [panel, setPanel] = createSignal<'left' | 'right'>()
  const [docked, setDocked] = createSignal(false)
  const savedQueries = () => (
    <ul class="m-0 list-none divide-y divide-border rounded-sm border border-border p-0 font-mono text-xs">
      <For each={SAVED_QUERIES}>{(name) => <li class="p-2.5">{name}</li>}</For>
    </ul>
  )

  return (
    <Section title={t('devUi.sections.overlays')}>
      <Cell title={t('devUi.labels.dialog')}>
        <Button onClick={() => setDialogOpen(true)} data-testid="dev-dialog-trigger">
          {t('devUi.labels.openDialog')}
        </Button>
        <Dialog
          open={dialogOpen()}
          onOpenChange={setDialogOpen}
          title={t('devUi.labels.dialogTitle')}
          description={t('devUi.labels.dialogDesc')}
          footer={
            <>
              <Button size="sm" onClick={() => setDialogOpen(false)}>
                {t('devUi.labels.cancel')}
              </Button>
              <Button variant="danger" size="sm" onClick={() => setDialogOpen(false)}>
                {t('devUi.labels.dialogConfirm')}
              </Button>
            </>
          }
        >
          <Input label={t('devUi.labels.inputLabel')} data-testid="dev-dialog-input" />
        </Dialog>
      </Cell>

      <Cell title={t('devUi.labels.sidePanels')}>
        <div class="flex flex-wrap gap-2">
          <Button onClick={() => setPanel('left')} data-testid="dev-left-panel-trigger">
            {t('devUi.labels.openLeftPanel')}
          </Button>
          <Button onClick={() => setPanel('right')} data-testid="dev-right-panel-trigger">
            {t('devUi.labels.openRightPanel')}
          </Button>
        </div>
        <SidePanel
          open={panel() !== undefined}
          onOpenChange={() => setPanel(undefined)}
          side={panel()}
          title={t('devUi.labels.panelTitle')}
          description={t('devUi.labels.panelDesc')}
        >
          {savedQueries()}
        </SidePanel>
      </Cell>

      <Cell title={t('devUi.labels.dockedPanel')} wide>
        <div class="flex h-72 w-full border border-border">
          <div class="flex min-w-0 flex-1 flex-col items-start gap-3 p-4">
            <Button onClick={() => setDocked(!docked())} data-testid="dev-docked-panel-trigger">
              {t('devUi.labels.toggleDockedPanel')}
            </Button>
            <Input label={t('devUi.labels.dockedPageField')} />
          </div>
          <SidePanel
            mode="docked"
            open={docked()}
            onOpenChange={setDocked}
            title={t('devUi.labels.panelTitle')}
            description={t('devUi.labels.panelDesc')}
          >
            {savedQueries()}
          </SidePanel>
        </div>
      </Cell>
    </Section>
  )
}
