import { createSignal, For, Show } from 'solid-js'
import IconCpu from '~icons/lucide/cpu'
import IconPlus from '~icons/lucide/plus'
import { translateApiError } from '../../api/errors'
import { Button, EmptyState, Skeleton, showToast } from '../../components'
import { useI18n } from '../../i18n/context'
import {
  createRunner,
  type NewPairingCode,
  type Runner,
  renameRunner,
  renewPairingCode,
} from './api'
import { ConnectGuide, type ShownCode } from './ConnectGuide'
import { RevokeRunnerDialog } from './RevokeRunnerDialog'
import { RunnerCommands } from './RunnerCommands'
import { RunnerNameDialog } from './RunnerNameDialog'
import { RunnerRow } from './RunnerRow'
import { createRunnerList } from './runnerList'

function shown(pairing: NewPairingCode): ShownCode {
  return { code: pairing.code, expiresAt: Date.now() + pairing.expires_in_seconds * 1000 }
}

/** The list of runners, with adding, connecting, renaming and revoking. */
export function RunnersPanel() {
  const { t } = useI18n()
  const list = createRunnerList()
  const [guide, setGuide] = createSignal<{ id: string; pairing: ShownCode } | undefined>(undefined)
  const [adding, setAdding] = createSignal(false)
  const [renaming, setRenaming] = createSignal<Runner | undefined>(undefined)
  const [revoking, setRevoking] = createSignal<Runner | undefined>(undefined)
  const [connectingId, setConnectingId] = createSignal<string | undefined>(undefined)
  const [codeError, setCodeError] = createSignal<string | undefined>(undefined)

  const add = async (name: string) => {
    const { runner, pairing } = await createRunner(name)
    // The guide needs the new runner in the list, or it would look removed.
    await list.reload()
    setCodeError(undefined)
    setGuide({ id: runner.id, pairing: shown(pairing) })
  }

  const newCode = async (id: string) => {
    if (connectingId() !== undefined) return
    setConnectingId(id)
    setCodeError(undefined)
    try {
      const pairing = await renewPairingCode(id)
      setGuide({ id, pairing: shown(pairing) })
    } catch (err) {
      const message = translateApiError(t, err)
      setCodeError(message)
      if (guide()?.id !== id) showToast({ title: message, variant: 'err' })
      void list.reload()
    } finally {
      setConnectingId(undefined)
    }
  }

  const rename = async (name: string) => {
    const target = renaming()
    if (!target) return
    await renameRunner(target.id, name)
    await list.reload()
    showToast({ title: t('runners.renamedToast'), variant: 'ok' })
  }

  return (
    <div class="d2d-grid border border-border" data-testid="settings-runner-tab">
      <div class="flex flex-wrap items-center justify-between gap-3 p-4">
        <div class="min-w-0">
          <h2 class="m-0 text-base font-semibold text-text">{t('runners.title')}</h2>
          <p class="m-0 mt-1 text-sm text-text-muted">{t('runners.description')}</p>
        </div>
        <Button
          variant="primary"
          size="sm"
          onClick={() => setAdding(true)}
          leadingIcon={<IconPlus class="size-3.5" aria-hidden="true" />}
          data-testid="runner-add"
        >
          {t('runners.add')}
        </Button>
      </div>

      <Show when={guide()}>
        {(open) => (
          <div class="p-4">
            <ConnectGuide
              runner={list.runners()?.find((item) => item.id === open().id)}
              pairing={open().pairing}
              renewing={connectingId() === open().id}
              renewError={codeError()}
              onNewCode={() => void newCode(open().id)}
              onClose={() => setGuide(undefined)}
            />
          </div>
        )}
      </Show>

      <Show when={list.error()}>
        {(error) => (
          <div class="flex flex-col items-start gap-2 p-4">
            <p role="alert" class="m-0 text-sm text-status-err">
              {translateApiError(t, error())}
            </p>
            <Button variant="secondary" size="sm" onClick={() => void list.reload()}>
              {t('runners.retry')}
            </Button>
          </div>
        )}
      </Show>

      <Show
        when={list.runners()}
        fallback={
          <Show when={!list.error()}>
            <div class="p-4">
              <Skeleton variant="text" lines={3} />
            </div>
          </Show>
        }
      >
        {(runners) => (
          <Show
            when={runners().length > 0}
            fallback={
              <div class="p-4">
                <EmptyState
                  data-testid="runners-empty"
                  icon={<IconCpu class="size-4" aria-hidden="true" />}
                  title={t('runners.emptyTitle')}
                  description={t('runners.emptyDescription')}
                />
              </div>
            }
          >
            <ul class="m-0 list-none divide-y divide-border p-0">
              <For each={runners()} keyed={(runner) => runner.id}>
                {(runner) => (
                  <RunnerRow
                    runner={runner()}
                    connecting={connectingId() === runner().id}
                    onConnect={() => void newCode(runner().id)}
                    onRename={() => setRenaming(runner())}
                    onRevoke={() => setRevoking(runner())}
                  />
                )}
              </For>
            </ul>
          </Show>
        )}
      </Show>

      <div class="p-4">
        <RunnerCommands />
      </div>

      <RunnerNameDialog
        open={adding()}
        title={t('runners.addDialog.title')}
        description={t('runners.addDialog.description')}
        confirmLabel={t('runners.addDialog.confirm')}
        initialName={t('runners.addDialog.defaultName')}
        onOpenChange={setAdding}
        onSubmit={add}
      />
      <RunnerNameDialog
        open={renaming() !== undefined}
        title={t('runners.renameDialog.title')}
        description={t('runners.renameDialog.description')}
        confirmLabel={t('runners.renameDialog.confirm')}
        initialName={renaming()?.name ?? ''}
        onOpenChange={(open) => {
          if (!open) setRenaming(undefined)
        }}
        onSubmit={rename}
      />
      <RevokeRunnerDialog
        runner={revoking()}
        onOpenChange={(open) => {
          if (!open) setRevoking(undefined)
        }}
        onRevoked={(id) => {
          if (guide()?.id === id) setGuide(undefined)
          void list.reload()
          showToast({ title: t('runners.revokedToast'), variant: 'ok' })
        }}
      />
    </div>
  )
}
