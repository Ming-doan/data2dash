import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const SourcesPage = lazy(() => import('./SourcesPage'))
const AddSourcePage = lazy(() => import('./AddSourcePage'))

export const sourceRoutes = defineRoutes([
  defineRoute({
    path: '/projects/:projectId/sources',
    component: SourcesPage,
  }),
  defineRoute({
    path: '/projects/:projectId/sources/new',
    component: AddSourcePage,
  }),
])
