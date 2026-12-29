import { defineRoute, defineRoutes } from '@solidjs/router'
import { lazy } from 'solid-js'

const ProjectsPage = lazy(() => import('./ProjectsPage'))
const ProjectDetailPage = lazy(() => import('./ProjectDetailPage'))
const ProjectSourcesPage = lazy(() => import('./ProjectSourcesPage'))
const InvitePage = lazy(() => import('./InvitePage'))

export const projectRoutes = defineRoutes([
  defineRoute({
    path: '/app',
    component: ProjectsPage,
  }),
  defineRoute({
    path: '/invite',
    component: InvitePage,
  }),
  defineRoute({
    path: '/projects/:projectId',
    component: ProjectDetailPage,
  }),
  defineRoute({
    path: '/projects/:projectId/sources',
    component: ProjectSourcesPage,
  }),
])
