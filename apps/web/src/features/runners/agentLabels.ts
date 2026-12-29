import type { AppTranslator } from '../../i18n/types'
import type { RunnerAgent } from './agentApi'

/** Product names, in plain text. They are not translated. */
export function programName(agent: string): string | undefined {
  if (agent === 'claude') return 'Claude Code'
  if (agent === 'codex') return 'Codex'
  // A program of a newer runner. It is empty when nothing is set up.
  return agent || undefined
}

export function methodLabel(t: AppTranslator, method: string | null): string | undefined {
  switch (method) {
    case 'claude-plan':
      return t('runners.agent.methods.claudePlan')
    case 'anthropic-console':
      return t('runners.agent.methods.console')
    case 'anthropic-api-key':
      return t('runners.agent.methods.anthropicKey')
    case 'openai-api-key':
      return t('runners.agent.methods.openaiKey')
    case 'chatgpt-device':
      return t('runners.agent.methods.chatgpt')
    case 'custom-provider':
      return t('runners.agent.methods.provider')
    case 'azure-openai':
      return t('runners.agent.methods.azure')
    default:
      // A method of a newer runner.
      return method ?? undefined
  }
}

/** What a state means, and the command that helps. */
export function stateStep(
  t: AppTranslator,
  agent: RunnerAgent,
): { text: string; command?: string } {
  switch (agent.state) {
    case 'ready':
      return { text: t('runners.agent.state.ready') }
    case 'not_set_up':
      return { text: t('runners.agent.state.notSetUp'), command: 'data2dash login' }
    case 'not_installed':
      return { text: t('runners.agent.state.notInstalled'), command: 'data2dash login' }
    case 'outdated':
      return {
        text: t('runners.agent.state.outdated', { minimum: agent.minimum_version ?? '' }),
        command: 'data2dash update',
      }
    case 'not_logged_in':
      return { text: t('runners.agent.state.notLoggedIn'), command: 'data2dash login' }
    case 'other_login':
      return { text: t('runners.agent.state.otherLogin'), command: 'data2dash login' }
    case 'not_supported':
      return { text: t('runners.agent.state.notSupported'), command: 'data2dash login' }
    case 'unknown':
      return { text: t('runners.agent.state.unknown'), command: 'data2dash logs' }
  }
}

export function formatDay(locale: string, time: string): string {
  return new Intl.DateTimeFormat(locale, { dateStyle: 'long' }).format(new Date(time))
}
