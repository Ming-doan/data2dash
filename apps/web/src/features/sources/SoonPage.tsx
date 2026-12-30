import { useLocation, useParams } from '@solidjs/router'
import { useI18n } from '../../i18n/context'
import { ProjectFrame } from './ProjectFrame'
import { SourcesTabs } from './SourcesTabs'

/** The tabs of the Sources area that are not built yet. */
export default function SoonPage() {
  const { t } = useI18n()
  const params = useParams<{ projectId: string }>()
  const location = useLocation()
  const tab = () => (location.pathname.endsWith('/query') ? 'query' : 'relationship')
  const title = () => (tab() === 'query' ? t('explore.tabs.query') : t('explore.tabs.relationship'))
  const text = () => (tab() === 'query' ? t('explore.soon.query') : t('explore.soon.relationship'))

  return (
    <ProjectFrame projectId={params.projectId} data-testid="sources-soon-page">
      {(project) => (
        <>
          <SourcesTabs
            projectId={project().id}
            current={tab()}
            canAdd={project().role === 'owner'}
          />
          <div class="px-4 py-5">
            <h1 class="m-0 text-lg font-bold tracking-tight text-text">{title()}</h1>
            <p class="m-0 mt-2 text-sm text-text">{text()}</p>
          </div>
        </>
      )}
    </ProjectFrame>
  )
}
