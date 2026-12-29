import { createEffect, createSignal, For, onCleanup, Show } from 'solid-js'
import IconLogOut from '~icons/lucide/log-out'
import IconMail from '~icons/lucide/mail'
import IconRefreshCw from '~icons/lucide/refresh-cw'
import IconTrash2 from '~icons/lucide/trash-2'
import IconX from '~icons/lucide/x'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Badge, Button, Dialog, Input, Select, showToast } from '../../components'
import { useI18n } from '../../i18n/context'
import { AuthAlert } from '../auth/components/AuthAlert'
import { validateEmail } from '../auth/validation'
import {
  changeMemberRole,
  createInvitation,
  type InviteRole,
  leaveProject,
  listInvitations,
  listMemberLog,
  listMembers,
  type MemberAction,
  type MemberEvent,
  type Project,
  type ProjectInvitation,
  type ProjectMember,
  type ProjectRole,
  removeMember,
  resendInvitation,
  withdrawInvitation,
} from '../projects/api'
import { notifyProjectsChanged, projectsRevision } from '../projects/projectEvents'

export interface MembersSectionProps {
  project: Project
  currentUserId: string
  onLeft: () => void
}

function roleLabel(t: ReturnType<typeof useI18n>['t'], role: ProjectRole): string {
  switch (role) {
    case 'owner':
      return t('projects.roles.owner')
    case 'editor':
      return t('projects.roles.editor')
    case 'viewer':
      return t('projects.roles.viewer')
  }
}

function formatEventText(
  t: ReturnType<typeof useI18n>['t'],
  event: MemberEvent,
): { action: string; actor: string; target: string } {
  const actor = event.actor_former
    ? t('settings.members.formerMember')
    : event.actor_name?.trim() || event.actor_email || t('settings.members.formerMember')
  const target = event.target_former
    ? t('settings.members.formerMember')
    : event.target_name?.trim() || event.target_email || t('settings.members.formerMember')
  const newRole = event.new_role ? roleLabel(t, event.new_role) : ''
  const oldRole = event.old_role ? roleLabel(t, event.old_role) : ''

  const action = (code: MemberAction): string => {
    switch (code) {
      case 'invited':
        return t('settings.members.logInvited', { actor, target, role: newRole })
      case 'invitation_resent':
        return t('settings.members.logResent', { actor, target, role: newRole })
      case 'invitation_withdrawn':
        return t('settings.members.logWithdrawn', { actor, target })
      case 'joined':
        return t('settings.members.logJoined', { target, role: newRole })
      case 'role_changed':
        return t('settings.members.logRoleChanged', {
          actor,
          target,
          oldRole,
          newRole,
        })
      case 'removed':
        return t('settings.members.logRemoved', { actor, target })
      case 'left':
        return t('settings.members.logLeft', { target })
    }
  }

  return { action: action(event.action), actor, target }
}

export function MembersSection(props: MembersSectionProps) {
  const { t, locale } = useI18n()

  const isOwner = () => props.project.role === 'owner'
  const [members, setMembers] = createSignal<ProjectMember[]>([])
  const [invitations, setInvitations] = createSignal<ProjectInvitation[]>([])
  const [events, setEvents] = createSignal<MemberEvent[]>([])
  const [loadError, setLoadError] = createSignal<string | undefined>()
  const [actionError, setActionError] = createSignal<string | undefined>()

  const [inviteEmail, setInviteEmail] = createSignal('')
  const [inviteEmailError, setInviteEmailError] = createSignal<string | undefined>()
  const [inviteRole, setInviteRole] = createSignal<InviteRole>('editor')
  const [inviting, setInviting] = createSignal(false)

  const [busyMemberId, setBusyMemberId] = createSignal<string | null>(null)
  const [busyInviteId, setBusyInviteId] = createSignal<string | null>(null)
  const [leaveOpen, setLeaveOpen] = createSignal(false)
  const [leaving, setLeaving] = createSignal(false)

  let activeController: AbortController | undefined
  onCleanup(() => activeController?.abort())

  const loadData = () => {
    activeController?.abort()
    const controller = new AbortController()
    activeController = controller
    const projectId = props.project.id
    const owner = isOwner()
    setLoadError(undefined)

    const membersPromise = listMembers(projectId, controller.signal)
    const invitationsPromise = owner
      ? listInvitations(projectId, controller.signal)
      : Promise.resolve<ProjectInvitation[]>([])
    const logPromise = owner
      ? listMemberLog(projectId, controller.signal)
      : Promise.resolve<MemberEvent[]>([])

    void Promise.all([membersPromise, invitationsPromise, logPromise])
      .then(([loadedMembers, loadedInvitations, loadedEvents]) => {
        if (controller.signal.aborted) return
        setMembers(loadedMembers)
        setInvitations(loadedInvitations)
        setEvents(loadedEvents)
      })
      .catch((err: unknown) => {
        if (!controller.signal.aborted) {
          setLoadError(translateApiError(t, err))
        }
      })
  }

  createEffect(
    () => ({ id: props.project.id, role: props.project.role, rev: projectsRevision() }),
    () => {
      loadData()
    },
  )

  const inviteRoleOptions = () => [
    { value: 'editor' as const, label: t('projects.roles.editor') },
    { value: 'viewer' as const, label: t('projects.roles.viewer') },
  ]

  const formatDate = (iso: string) =>
    new Intl.DateTimeFormat(locale(), { dateStyle: 'medium', timeStyle: 'short' }).format(
      new Date(iso),
    )

  const handleInvite = async (event: SubmitEvent) => {
    event.preventDefault()
    if (!isOwner() || inviting()) return

    setActionError(undefined)
    const trimmed = inviteEmail().trim()
    const issue = validateEmail(trimmed)
    if (issue === 'required') {
      setInviteEmailError(t('auth.validation.emailRequired'))
      return
    }
    if (issue === 'invalid') {
      setInviteEmailError(t('auth.validation.emailInvalid'))
      return
    }
    setInviteEmailError(undefined)

    setInviting(true)
    try {
      await createInvitation(props.project.id, trimmed, inviteRole(), locale())
      setInviteEmail('')
      showToast({ title: t('settings.members.invitedToast'), variant: 'ok' })
      notifyProjectsChanged()
      loadData()
    } catch (err) {
      if (err instanceof ApiRequestError && err.code === 'invalid_email') {
        setInviteEmailError(translateApiError(t, err))
      } else {
        setActionError(translateApiError(t, err))
      }
    } finally {
      setInviting(false)
    }
  }

  const handleResend = async (invitationId: string) => {
    if (busyInviteId()) return
    setActionError(undefined)
    setBusyInviteId(invitationId)
    try {
      await resendInvitation(props.project.id, invitationId, locale())
      showToast({ title: t('settings.members.resentToast'), variant: 'ok' })
      loadData()
    } catch (err) {
      setActionError(translateApiError(t, err))
    } finally {
      setBusyInviteId(null)
    }
  }

  const handleWithdraw = async (invitationId: string) => {
    if (busyInviteId()) return
    setActionError(undefined)
    setBusyInviteId(invitationId)
    try {
      await withdrawInvitation(props.project.id, invitationId)
      showToast({ title: t('settings.members.withdrawnToast'), variant: 'ok' })
      notifyProjectsChanged()
      loadData()
    } catch (err) {
      setActionError(translateApiError(t, err))
    } finally {
      setBusyInviteId(null)
    }
  }

  const handleRoleChange = async (member: ProjectMember, nextRole: InviteRole) => {
    if (busyMemberId() || member.role === nextRole) return
    setActionError(undefined)
    setBusyMemberId(member.id)
    try {
      await changeMemberRole(props.project.id, member.id, nextRole)
      showToast({ title: t('settings.members.roleUpdatedToast'), variant: 'ok' })
      notifyProjectsChanged()
      loadData()
    } catch (err) {
      setActionError(translateApiError(t, err))
    } finally {
      setBusyMemberId(null)
    }
  }

  const handleRemove = async (memberId: string) => {
    if (busyMemberId()) return
    setActionError(undefined)
    setBusyMemberId(memberId)
    try {
      await removeMember(props.project.id, memberId)
      showToast({ title: t('settings.members.removedToast'), variant: 'ok' })
      notifyProjectsChanged()
      loadData()
    } catch (err) {
      setActionError(translateApiError(t, err))
    } finally {
      setBusyMemberId(null)
    }
  }

  const handleLeave = async () => {
    if (leaving()) return
    setLeaving(true)
    setActionError(undefined)
    try {
      await leaveProject(props.project.id)
      setLeaveOpen(false)
      showToast({ title: t('settings.members.leftToast'), variant: 'ok' })
      notifyProjectsChanged()
      props.onLeft()
    } catch (err) {
      setActionError(translateApiError(t, err))
    } finally {
      setLeaving(false)
    }
  }

  return (
    <div class="p-4" data-testid="settings-members-section">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h3 class="m-0 text-base font-semibold text-text">{t('settings.members.title')}</h3>
          <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.members.description')}</p>
        </div>
        <Badge variant="neutral" data-testid="members-count-badge">
          {members().length === 1
            ? t('settings.members.countOne')
            : t('settings.members.count', { count: String(members().length) })}
        </Badge>
      </div>

      <Show when={loadError()}>
        {(message) => (
          <div class="mt-4 max-w-lg">
            <AuthAlert variant="err" message={message()} />
          </div>
        )}
      </Show>

      <Show when={actionError()}>
        {(message) => (
          <div class="mt-4 max-w-lg" data-testid="members-action-error">
            <AuthAlert variant="err" message={message()} />
          </div>
        )}
      </Show>

      <Show when={isOwner()}>
        <div class="mt-4 flex max-w-2xl flex-col gap-3 rounded-sm border border-border bg-surface p-4">
          <AuthAlert
            variant="info"
            message={t('settings.members.inviteNotice')}
            data-testid="members-sharing-notice"
          />

          <form
            novalidate
            onSubmit={(e) => void handleInvite(e)}
            class="flex flex-col gap-3 sm:flex-row sm:items-end"
          >
            <div class="min-w-0 flex-1">
              <Input
                id="invite-email-input"
                type="email"
                label={t('settings.members.inviteEmailLabel')}
                placeholder={t('auth.fields.emailPlaceholder')}
                value={inviteEmail()}
                error={inviteEmailError()}
                disabled={inviting()}
                onChange={(value) => {
                  setInviteEmail(value)
                  if (inviteEmailError()) setInviteEmailError(undefined)
                }}
                data-testid="invite-email-input"
              />
            </div>
            <div class="w-full sm:w-44">
              <Select<InviteRole>
                id="invite-role-select"
                label={t('settings.members.inviteRoleLabel')}
                options={inviteRoleOptions()}
                value={inviteRole()}
                onChange={setInviteRole}
                disabled={inviting()}
                data-testid="invite-role-select"
              />
            </div>
            <Button
              type="submit"
              variant="primary"
              size="sm"
              loading={inviting()}
              leadingIcon={<IconMail class="size-3.5" aria-hidden="true" />}
              data-testid="invite-submit"
            >
              {inviting() ? t('settings.members.inviting') : t('settings.members.inviteAction')}
            </Button>
          </form>
        </div>
      </Show>

      <div class="mt-5 flex max-w-2xl flex-col divide-y divide-border rounded-sm border border-border">
        <For each={members()} keyed={(member) => member.id}>
          {(member) => {
            const displayLabel = () =>
              member().display_name?.trim() || t('settings.members.unnamedMember')
            const isSelf = () => member().user_id === props.currentUserId
            const isRowBusy = () => busyMemberId() === member().id
            return (
              <div
                class="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                data-testid="member-row"
                data-member-role={member().role}
              >
                <div class="min-w-0 flex-1">
                  <div class="flex flex-wrap items-center gap-2">
                    <span
                      class="text-sm font-medium text-text break-words"
                      data-testid="member-name"
                    >
                      {displayLabel()}
                    </span>
                    <Show when={isSelf()}>
                      <Badge variant="accent">{t('settings.members.youBadge')}</Badge>
                    </Show>
                  </div>
                  <Show when={member().email}>
                    {(email) => (
                      <p
                        class="m-0 mt-0.5 font-mono text-xs text-text-muted break-all"
                        data-testid="member-email"
                      >
                        {email()}
                      </p>
                    )}
                  </Show>
                </div>

                <div class="flex items-center gap-2">
                  <Show
                    when={isOwner() && member().role !== 'owner'}
                    fallback={
                      <Badge variant={member().role === 'owner' ? 'accent' : 'neutral'}>
                        {roleLabel(t, member().role)}
                      </Badge>
                    }
                  >
                    <Select<InviteRole>
                      label={t('settings.members.roleSelectLabel', { name: displayLabel() })}
                      hideLabel
                      options={inviteRoleOptions()}
                      value={member().role === 'editor' ? 'editor' : 'viewer'}
                      onChange={(next) => void handleRoleChange(member(), next)}
                      disabled={isRowBusy()}
                      triggerClass="h-8 min-w-32 text-xs"
                      data-testid="member-role-select"
                    />
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={isRowBusy()}
                      loading={isRowBusy()}
                      onClick={() => void handleRemove(member().id)}
                      leadingIcon={<IconTrash2 class="size-3.5" aria-hidden="true" />}
                      data-testid="member-remove"
                    >
                      {t('settings.members.removeAction')}
                    </Button>
                  </Show>
                </div>
              </div>
            )
          }}
        </For>
      </div>

      <Show when={isOwner() && invitations().length > 0}>
        <div class="mt-6 max-w-2xl" data-testid="pending-invitations-section">
          <h4 class="m-0 text-sm font-semibold text-text">{t('settings.members.pendingTitle')}</h4>
          <div class="mt-2 flex flex-col divide-y divide-border rounded-sm border border-border">
            <For each={invitations()} keyed={(inv) => inv.id}>
              {(inv) => {
                const busy = () => busyInviteId() === inv().id
                return (
                  <div
                    class="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                    data-testid="invitation-row"
                  >
                    <div class="min-w-0 flex-1">
                      <div class="flex flex-wrap items-center gap-2">
                        <span class="font-mono text-sm text-text break-all">{inv().email}</span>
                        <Badge variant="neutral">{roleLabel(t, inv().role)}</Badge>
                      </div>
                      <p class="m-0 mt-0.5 text-xs text-text-muted">
                        {t('settings.members.expiresAt', { date: formatDate(inv().expires_at) })}
                      </p>
                    </div>
                    <div class="flex items-center gap-2">
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={busy()}
                        onClick={() => void handleResend(inv().id)}
                        leadingIcon={<IconRefreshCw class="size-3.5" aria-hidden="true" />}
                        data-testid="invitation-resend"
                      >
                        {t('settings.members.resendAction')}
                      </Button>
                      <Button
                        variant="danger"
                        size="sm"
                        disabled={busy()}
                        onClick={() => void handleWithdraw(inv().id)}
                        leadingIcon={<IconX class="size-3.5" aria-hidden="true" />}
                        data-testid="invitation-withdraw"
                      >
                        {t('settings.members.withdrawAction')}
                      </Button>
                    </div>
                  </div>
                )
              }}
            </For>
          </div>
        </div>
      </Show>

      <Show when={!isOwner()}>
        <div
          class="mt-6 flex max-w-2xl flex-wrap items-center justify-between gap-4 rounded-sm border border-border p-4"
          data-testid="leave-project-section"
        >
          <div class="min-w-0 max-w-lg">
            <h4 class="m-0 text-sm font-semibold text-status-err">
              {t('settings.members.leaveTitle')}
            </h4>
            <p class="m-0 mt-1 text-sm text-text-muted">{t('settings.members.leaveDescription')}</p>
          </div>
          <Button
            variant="danger"
            size="sm"
            onClick={() => setLeaveOpen(true)}
            leadingIcon={<IconLogOut class="size-3.5" aria-hidden="true" />}
            data-testid="leave-project-open"
          >
            {t('settings.members.leaveAction')}
          </Button>
        </div>

        <Dialog
          open={leaveOpen()}
          onOpenChange={(open) => {
            if (!leaving()) setLeaveOpen(open)
          }}
          title={t('settings.members.leaveDialogTitle')}
          description={t('settings.members.leaveDialogDescription', {
            name: props.project.name,
          })}
          size="sm"
          data-testid="leave-project-dialog"
          footer={
            <>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => setLeaveOpen(false)}
                disabled={leaving()}
              >
                {t('settings.personal.cancelAction')}
              </Button>
              <Button
                variant="danger"
                size="sm"
                loading={leaving()}
                onClick={() => void handleLeave()}
                data-testid="leave-project-confirm"
              >
                {t('settings.members.leaveAction')}
              </Button>
            </>
          }
        >
          <p class="m-0 text-sm text-text-muted">{t('settings.members.leaveDialogHint')}</p>
        </Dialog>
      </Show>

      <Show when={isOwner() && events().length > 0}>
        <div class="mt-6 max-w-2xl" data-testid="members-log">
          <h4 class="m-0 text-sm font-semibold text-text">{t('settings.members.logTitle')}</h4>
          <div class="mt-2 flex flex-col divide-y divide-border rounded-sm border border-border">
            <For each={events()} keyed={(event) => event.id}>
              {(event) => {
                const formatted = () => formatEventText(t, event())
                return (
                  <div
                    class="flex flex-wrap items-baseline justify-between gap-2 px-4 py-2.5 text-xs"
                    data-testid="member-log-row"
                  >
                    <span class="text-text">{formatted().action}</span>
                    <span class="font-mono text-text-muted">{formatDate(event().created_at)}</span>
                  </div>
                )
              }}
            </For>
          </div>
        </div>
      </Show>
    </div>
  )
}
