import { createSignal } from 'solid-js'
import IconEllipsis from '~icons/lucide/ellipsis'
import { Button, Menu, ScrollingTabStrip, Tabs } from '../../../components'
import { useI18n } from '../../../i18n/context'
import { Cell, Section } from '../Section'

export function NavigationSection() {
  const { t } = useI18n()
  const [active, setActive] = createSignal('overview')
  const [chosen, setChosen] = createSignal('')

  const stripTabs = () => [
    { id: 'overview', label: t('devUi.labels.tabOverview') },
    { id: 'revenue', label: 'Doanh thu quý IV — Toàn quốc', badge: 12 },
    { id: 'retention', label: 'Tỷ lệ giữ chân khách hàng mới', badge: 4 },
    { id: 'locked', label: t('devUi.labels.disabled'), disabled: true },
    { id: 'campaign', label: 'Hiệu suất chiến dịch tháng 12' },
    { id: 'returns', label: 'Phân tích đơn hàng hoàn trả' },
    { id: 'stock', label: 'Báo cáo tồn kho kho vận miền Nam' },
    { id: 'cost', label: 'Chi phí vận hành theo chi nhánh' },
  ]

  const menuItems = () => [
    {
      id: 'rename',
      label: t('devUi.labels.menuRename'),
      shortcut: 'R',
      onSelect: () => setChosen(t('devUi.labels.menuRename')),
    },
    {
      id: 'duplicate',
      label: t('devUi.labels.menuDuplicate'),
      onSelect: () => setChosen(t('devUi.labels.menuDuplicate')),
    },
    { id: 'archive', label: t('devUi.labels.disabled'), disabled: true, onSelect: () => {} },
    { id: 'separator', type: 'separator' as const },
    {
      id: 'delete',
      label: t('devUi.labels.menuDelete'),
      danger: true,
      onSelect: () => setChosen(t('devUi.labels.menuDelete')),
    },
  ]

  return (
    <Section title={t('devUi.sections.navigation')}>
      <Cell title={t('devUi.labels.tabs')}>
        <Tabs
          data-testid="dev-tabs"
          items={[
            {
              value: 'overview',
              label: t('devUi.labels.tabOverview'),
              content: () => <p class="m-0">{t('devUi.labels.interSample')}</p>,
            },
            {
              value: 'sources',
              label: t('devUi.labels.tabSources'),
              badge: 3,
              content: () => <p class="m-0">{t('devUi.labels.longValue')}</p>,
            },
            {
              value: 'admin',
              label: t('devUi.labels.disabled'),
              disabled: true,
              content: () => null,
            },
          ]}
        />
      </Cell>

      <Cell title={t('devUi.labels.menus')}>
        <div class="flex items-center gap-2">
          <Menu
            label={t('devUi.labels.menuTrigger')}
            triggerTestId="dev-menu-trigger"
            items={menuItems()}
          />
          <Menu
            iconOnly
            label={t('devUi.labels.menuMore')}
            icon={<IconEllipsis class="size-4" aria-hidden="true" />}
            triggerTestId="dev-icon-menu-trigger"
            items={menuItems()}
          />
        </div>
        <p class="m-0 text-xs text-text-muted" data-testid="dev-menu-choice">
          {chosen()}
        </p>
      </Cell>

      <Cell title={t('devUi.labels.tabStrip')} wide>
        <ScrollingTabStrip
          data-testid="dev-tab-strip"
          ariaLabel={t('devUi.labels.tabStrip')}
          tabs={stripTabs()}
          activeId={active()}
          onSelect={setActive}
          trailingAction={
            <Button variant="primary" size="sm">
              {t('devUi.labels.newDashboard')}
            </Button>
          }
        />
      </Cell>
    </Section>
  )
}
