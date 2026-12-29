import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const SourcesPage = lazy(() => import('./SourcesPage'))
const AddSourcePage = lazy(() => import('./AddSourcePage'))
const SoonPage = lazy(() => import('./SoonPage'))

export const sourceRoutes = defineRoutes([
  defineRoute({
    path: '/projects/:projectId/sources',
    component: SourcesPage,
  }),
  defineRoute({
    path: '/projects/:projectId/sources/new',
    component: AddSourcePage,
  }),
  defineRoute({
    path: '/projects/:projectId/sources/relationship',
    component: SoonPage,
  }),
  defineRoute({
    path: '/projects/:projectId/sources/query',
    component: SoonPage,
  }),
])
