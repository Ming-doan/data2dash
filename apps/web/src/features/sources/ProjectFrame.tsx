import type { JSX } from '@solidjs/web'
import { createMemo, createSignal, Errored, Loading, Show } from 'solid-js'
import { ApiRequestError } from '../../api/errors'
import { NotFoundPage } from '../../app/NotFoundPage'
import { getProject, type Project } from '../projects/api'
import { projectsRevision } from '../projects/projectEvents'
import { LoadError, PageLoading } from './LoadState'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/** A page of one project: the project is read first, and again when it changes. */
export function ProjectFrame(props: {
  projectId: string
  'data-testid': string
  children: (project: () => Project) => JSX.Element
}) {
  const [reads, setReads] = createSignal(0)
  const project = createMemo(async () => {
    reads()
    projectsRevision()
    return getProject(props.projectId)
  })
  const isNotFound = (error: unknown) => error instanceof ApiRequestError && error.status === 404

  return (
    <Show when={UUID_RE.test(props.projectId)} fallback={<NotFoundPage />}>
      <Errored
        fallback={(error, reset) => (
          <Show when={!isNotFound(error())} fallback={<NotFoundPage />}>
            <div class="p-4">
              <LoadError
                error={error()}
                onRetry={() => {
                  setReads((n) => n + 1)
                  reset()
                }}
              />
            </div>
          </Show>
        )}
      >
        <Loading fallback={<PageLoading />}>
          <section class="d2d-grid border-b border-border" data-testid={props['data-testid']}>
            {props.children(project)}
          </section>
        </Loading>
      </Errored>
    </Show>
  )
}
