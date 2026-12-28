import type { MatchDictionary } from '../../../i18n/types'
import type { homeEn } from './en'

export const homeVi: MatchDictionary<typeof homeEn> = {
  home: {
    title: 'Khung ứng dụng',
    subtitle: 'Đã kết nối với máy chủ nền tảng Data2Dash.',
    loading: 'Đang kiểm tra trạng thái máy chủ...',
    serverLabel: 'Máy chủ nền tảng',
    versionLabel: 'Phiên bản',
    liveLabel: 'Kênh trực tiếp',
    themeLabel: 'Giao diện hiện tại',
    serverUnavailable: 'Không thể tải trạng thái máy chủ: {{ reason }}',
    retry: 'Thử lại',
  },
}
