import { createEffect, createSignal, For, Show } from 'solid-js'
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
import { RunnerListError } from './RunnerListError'
import { RunnerNameDialog } from './RunnerNameDialog'
import { RunnerRow } from './RunnerRow'
import { createRunnerList } from './runnerList'

/**
 * How long a runner must stay connected to count in the guide. The pairing step of the installer
 * connects for a moment, before the sign-in.
 */
const SETTLED_AFTER_MS = 1000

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
  // The runner of the guide that has stayed connected once. Until then its sign-in runs.
  const [settledId, setSettledId] = createSignal<string | undefined>(undefined)
  const guided = () => list.runners()?.find((item) => item.id === guide()?.id)
  const signingIn = (id: string) => guide()?.id === id && settledId() !== id

  createEffect(
    () => (guided()?.status === 'online' ? guided()?.id : undefined),
    (id) => {
      if (id === undefined) return
      const timer = setTimeout(() => setSettledId(id), SETTLED_AFTER_MS)
      return () => clearTimeout(timer)
    },
  )

  const openGuide = (id: string, pairing: NewPairingCode) => {
    setSettledId(undefined)
    setGuide({ id, pairing: shown(pairing) })
  }

  const add = async (name: string) => {
    const { runner, pairing } = await createRunner(name)
    // The guide needs the new runner in the list, also when the next read fails.
    list.add(runner)
    setCodeError(undefined)
    openGuide(runner.id, pairing)
    void list.reload()
  }

  const newCode = async (id: string) => {
    if (connectingId() !== undefined) return
    setConnectingId(id)
    setCodeError(undefined)
    try {
      const pairing = await renewPairingCode(id)
      openGuide(id, pairing)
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

      <Show when={list.error()}>
        {(error) => (
          <div class="p-4">
            <RunnerListError error={error()} onRetry={() => void list.reload()} />
          </div>
        )}
      </Show>

      <Show when={guide()}>
        {(open) => (
          <div class="p-4">
            <ConnectGuide
              runner={guided()}
              settled={settledId() === open().id}
              pairing={open().pairing}
              renewing={connectingId() === open().id}
              renewError={codeError()}
              onNewCode={() => void newCode(open().id)}
              onClose={() => setGuide(undefined)}
            />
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
                    signingIn={signingIn(runner().id)}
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
