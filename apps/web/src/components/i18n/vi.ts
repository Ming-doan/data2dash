import type { MatchDictionary } from '../../i18n/types'
import type { uiEn } from './en'

export const uiVi: MatchDictionary<typeof uiEn> = {
  ui: {
    close: 'Đóng',
    loading: 'Đang tải',
    selectPlaceholder: 'Chọn một mục',
    notifications: 'Thông báo',
    scrollLeft: 'Cuộn thẻ sang trái',
    scrollRight: 'Cuộn thẻ sang phải',
    copyCell: 'Sao chép ô',
    copiedCell: 'Đã sao chép',
    stepProgress: 'Bước {{current}} / {{total}}',
    stepPrevious: 'Trước đó',
    stepNext: 'Tiếp tục',
    stepFinish: 'Hoàn tất',
    tableEmpty: 'Không có dòng dữ liệu nào.',
    treeEmpty: 'Không tìm thấy mục nào.',
  },
}
