import type { MatchDictionary } from '../../i18n/types'
import type { shellEn } from './en'

export const shellVi: MatchDictionary<typeof shellEn> = {
  shell: {
    brand: 'Data2Dash',
    nav: {
      label: 'Điều hướng chính',
      home: 'Trang chủ',
    },
    theme: {
      label: 'Giao diện',
      system: 'Hệ thống',
      light: 'Sáng',
      dark: 'Tối',
    },
    language: {
      label: 'Ngôn ngữ',
      en: 'Tiếng Anh',
      vi: 'Tiếng Việt',
    },
    socket: {
      connected: 'Đã kết nối',
      connecting: 'Đang kết nối',
      reconnecting: 'Đang kết nối lại',
      disconnected: 'Mất kết nối',
    },
  },
  errorPage: {
    title: 'Đã xảy ra lỗi',
    description: 'Không thể tải trang. Vui lòng thử lại hoặc quay về trang chủ.',
    retry: 'Thử lại',
    goHome: 'Về trang chủ',
  },
  notFound: {
    title: 'Không tìm thấy trang',
    description: 'Trang bạn yêu cầu không tồn tại.',
    goHome: 'Về trang chủ',
  },
  errors: {
    not_found: 'Không tìm thấy mục được yêu cầu.',
    method_not_allowed: 'Hành động này không được phép.',
    payload_too_large: 'Yêu cầu quá lớn.',
    invalid_request: 'Yêu cầu không hợp lệ.',
    internal_error: 'Máy chủ đã gặp lỗi.',
    origin_not_allowed: 'Nguồn truy cập này không được phép.',
    too_many_connections: 'Quá nhiều kết nối đang mở.',
    rate_limited: 'Quá nhiều yêu cầu. Vui lòng thử lại sau.',
    database_unavailable: 'Cơ sở dữ liệu hiện không khả dụng.',
    runner_offline: 'Runner đang ngoại tuyến.',
    runner_busy: 'Runner đang bận. Vui lòng thử lại sau.',
    runner_timeout: 'Runner phản hồi quá lâu.',
    runner_outdated: 'Phiên bản runner quá cũ. Hãy cập nhật rồi thử lại.',
    runner_error: 'Runner không thể thực hiện yêu cầu này.',
    runner_name_invalid: 'Hãy nhập tên có từ 1 đến 60 ký tự.',
    runner_already_paired: 'Runner này đã được ghép nối. Hãy thu hồi nó để ghép nối lại.',
    too_many_runners: 'Bạn có quá nhiều runner. Hãy thu hồi một runner trước.',
    not_logged_in: 'Vui lòng đăng nhập.',
    invalid_credentials: 'Email hoặc mật khẩu không đúng, hoặc email chưa được xác nhận.',
    invalid_email: 'Hãy nhập địa chỉ email hợp lệ.',
    password_too_short: 'Hãy dùng ít nhất 10 ký tự.',
    password_too_long: 'Hãy dùng nhiều nhất 256 ký tự.',
    password_too_common: 'Mật khẩu này quá phổ biến. Hãy chọn mật khẩu khác.',
    wrong_password: 'Mật khẩu hiện tại không đúng.',
    link_invalid: 'Liên kết này đã được dùng hoặc đã hết hạn. Hãy yêu cầu liên kết mới.',
    network_error: 'Không thể kết nối tới máy chủ.',
    unknown: 'Đã xảy ra lỗi không mong muốn.',
  },
}
