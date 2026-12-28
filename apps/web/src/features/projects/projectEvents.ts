import { createSignal } from 'solid-js'

const [projectsRevision, setProjectsRevision] = createSignal(0)

export { projectsRevision }

export function notifyProjectsChanged(): void {
  setProjectsRevision((n) => n + 1)
}
