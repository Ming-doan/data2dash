import type { MatchDictionary } from '../../../../i18n/types'
import type { exploreEn } from './en'

export const exploreVi: MatchDictionary<typeof exploreEn> = {
  explore: {
    tabs: {
      label: 'Khu vực nguồn dữ liệu',
      relationship: 'Quan hệ',
      sources: 'Nguồn dữ liệu',
      query: 'Truy vấn',
      new: 'Thêm nguồn mới',
    },
    soon: {
      relationship: 'Màn hình quan hệ giữa các bảng chưa được xây dựng.',
      query: 'Chức năng viết truy vấn chưa được xây dựng.',
    },
    tree: {
      label: 'Nguồn dữ liệu và bảng',
      noTables: 'Không có bảng',
      noColumns: 'Không có cột',
      retry: '{{ message }} Chọn để thử lại.',
    },
    search: {
      label: 'Tìm bảng và cột',
      working: 'Đang tìm',
      none: 'Không có bảng hay cột nào mang tên này.',
      more: 'Chỉ hiện 200 kết quả đầu tiên. Hãy gõ thêm để thu hẹp.',
    },
    cell: {
      null: 'NULL',
      empty: '(rỗng)',
      binary: 'nhị phân · {{ size }} byte',
      binaryCut: 'nhị phân · hơn {{ size }} byte',
      cut: 'bị cắt',
      cutLong: 'Giá trị này đã bị cắt. Chỉ hiện phần đầu.',
      copiedCut: 'Đã sao chép (giá trị bị cắt)',
    },
    rows: {
      title: 'Bảng',
      label: 'Các dòng của {{ name }}',
      back: 'Về danh sách bảng',
      empty: 'Bảng này không có dòng nào.',
      position: 'Dòng {{ from }} đến {{ to }}',
      positionOf: 'Dòng {{ from }} đến {{ to }} trong khoảng {{ total }}',
      previous: 'Trước',
      next: 'Sau',
      first: 'Trang đầu',
      unsorted: 'Xem không sắp xếp',
      offline: 'Danh sách bảng vẫn còn. Hãy khởi động runner rồi thử lại.',
      offsetLimit:
        'Danh sách dừng ở 10.000 dòng. Không có khóa chính để chia trang, nên không đọc được các dòng sau ở đây.',
      cutNote: 'Giá trị dài bị cắt. Khi sao chép chỉ lấy được phần đang hiện.',
    },
  },
}
