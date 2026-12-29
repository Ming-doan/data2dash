import { createSignal, onCleanup } from 'solid-js'
import { type Config, type Envelope, type TestResult, testSource } from '../api'

/** Longer than the time that the server gives the runner, so that its answer comes first. */
export const TEST_TIME_LIMIT_MS = 45_000

/** What is tested and then saved. The password is in the envelope, which only the runner opens. */
export interface Prepared {
  kind: string
  config: Config
  envelope?: Envelope | undefined
}

export type TestState =
  | { status: 'none' }
  | { status: 'running' }
  | { status: 'done'; result: TestResult }
  | { status: 'failed'; error: unknown }
  | { status: 'cancelled' }
  | { status: 'timeout' }

export function createTest(projectId: string) {
  const [state, setState] = createSignal<TestState>({ status: 'none' })
  let running: AbortController | undefined

  const run = async ({ kind, config, envelope }: Prepared) => {
    running?.abort()
    const controller = new AbortController()
    running = controller
    const timer = setTimeout(() => controller.abort('timeout'), TEST_TIME_LIMIT_MS)
    setState({ status: 'running' })
    try {
      const result = await testSource(
        projectId,
        { kind, config, sealed_secret: envelope ?? null },
        controller.signal,
      )
      if (running === controller) setState({ status: 'done', result })
    } catch (error) {
      if (running !== controller) return
      if (controller.signal.reason === 'timeout') setState({ status: 'timeout' })
      else setState({ status: 'failed', error })
    } finally {
      clearTimeout(timer)
    }
  }

  const stop = (next: TestState) => {
    running?.abort()
    running = undefined
    setState(next)
  }

  onCleanup(() => running?.abort())

  return {
    state,
    run,
    cancel: () => stop({ status: 'cancelled' }),
    reset: () => stop({ status: 'none' }),
  }
}
