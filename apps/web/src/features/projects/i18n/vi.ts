import type { MatchDictionary } from '../../../i18n/types'
import type { projectsEn } from './en'

export const projectsVi: MatchDictionary<typeof projectsEn> = {
  projects: {
    title: 'Dự án',
    subtitle: 'Không gian làm việc cho nguồn dữ liệu, truy vấn và bảng điều khiển.',
    settings: 'Cài đặt',
    newProject: 'Tạo dự án',
    loading: 'Đang tải dự án...',
    loadError: 'Không thể tải dự án: {{ reason }}',
    retry: 'Thử lại',
    loginRequiredTitle: 'Đăng nhập để xem dự án của bạn',
    loginAction: 'Đăng nhập',
    emptyTitle: 'Chưa có dự án nào',
    emptyDescription:
      'Tạo dự án để kết nối nguồn dữ liệu, chạy truy vấn và xây dựng bảng điều khiển.',
    noRunner: 'Chưa có runner',
    updatedAt: 'Cập nhật {{ date }}',
    cardMenu: 'Tác vụ cho dự án {{ name }}',
    open: 'Mở',
    delete: 'Xóa',
    createDialog: {
      title: 'Tạo dự án mới',
      description: 'Đặt tên cho dự án và chọn runner khi có sẵn.',
      nameLabel: 'Tên dự án',
      namePlaceholder: 'Nhập tên dự án',
      reroll: 'Tạo tên khác',
      runnerLabel: 'Runner',
      runnerPlaceholder: 'Chưa có runner',
      runnerDescription: 'Bạn có thể gắn runner sau trong phần Cài đặt.',
      cancel: 'Hủy',
      confirm: 'Tạo dự án',
    },
    deleteDialog: {
      title: 'Xóa dự án',
      description: 'Thao tác này xóa ngay lập tức dự án và dữ liệu của nó.',
      prompt: 'Nhập tên dự án để xác nhận:',
      inputLabel: 'Tên dự án',
      cancel: 'Hủy',
      confirm: 'Xóa dự án',
    },
    detail: {
      back: 'Tất cả dự án',
      settings: 'Cài đặt',
      loading: 'Đang tải dự án...',
      loadError: 'Không thể tải dự án: {{ reason }}',
      sourcesTitle: 'Nguồn dữ liệu và bảng điều khiển',
      sourcesBody: 'Kết nối, truy vấn và bảng điều khiển sẽ xuất hiện tại đây.',
    },
    sources: {
      title: 'Nguồn dữ liệu',
      subtitle: 'Quản lý kết nối dữ liệu cho {{ name }}.',
      emptyTitle: 'Chưa có nguồn dữ liệu',
      emptyDescription: 'Kết nối cơ sở dữ liệu và tệp tin sẽ được thêm ở Giai đoạn 2.',
      projectSettings: 'Cài đặt dự án',
    },
  },
}
