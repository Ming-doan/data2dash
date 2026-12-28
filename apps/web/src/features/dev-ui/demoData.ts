import type { TreeNode } from '../../components'

export interface DemoRow {
  id: string
  region: string
  orders: number
  revenue: number
  updated: string
  notes: string
}

export const DEMO_ROWS: readonly DemoRow[] = [
  {
    id: 'north',
    region: 'Hà Nội — Miền Bắc',
    orders: 14820,
    revenue: 3490250000,
    updated: '2026-12-28T10:15:00Z',
    notes: 'Tăng trưởng ổn định trong quý IV',
  },
  {
    id: 'central',
    region: 'Đà Nẵng — Miền Trung',
    orders: 6410,
    revenue: 1284900000,
    updated: '2026-12-28T10:12:00Z',
    notes: 'Đơn hàng doanh nghiệp tăng mạnh',
  },
  {
    id: 'south',
    region: 'TP. Hồ Chí Minh — Miền Nam',
    orders: 24105,
    revenue: 5870400000,
    updated: '2026-12-28T10:09:00Z',
    notes: 'Kênh trực tuyến chiếm 68% tổng giá trị đơn hàng của toàn khu vực',
  },
]

export const DEMO_TREE: readonly TreeNode[] = [
  {
    id: 'postgres',
    label: 'prod_postgres_vn',
    kind: 'source',
    meta: 'PostgreSQL',
    children: [
      {
        id: 'public',
        label: 'public',
        kind: 'schema',
        children: [
          {
            id: 'orders',
            label: 'don_hang_2026',
            kind: 'table',
            meta: '1.4M',
            children: [
              { id: 'orders.id', label: 'id', kind: 'column', meta: 'uuid' },
              { id: 'orders.revenue', label: 'doanh_thu', kind: 'column', meta: 'numeric' },
            ],
          },
          { id: 'archive', label: 'luu_tru_cu', kind: 'table', disabled: true },
          {
            id: 'long',
            label: 'bang_tong_hop_doanh_thu_theo_khu_vuc_va_kenh_ban_hang_hang_ngay',
            kind: 'table',
            meta: '86K',
          },
        ],
      },
    ],
  },
  { id: 'files', label: 'files', kind: 'folder', hasChildren: true, loading: true },
]
