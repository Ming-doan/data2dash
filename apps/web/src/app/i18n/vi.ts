import type { MatchDictionary } from '../../i18n/types'
import type { shellEn } from './en'

export const shellVi: MatchDictionary<typeof shellEn> = {
  shell: {
    brand: 'Data2Dash',
    back: 'Quay lại',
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
    not_logged_in: 'Vui lòng đăng nhập.',
    invalid_credentials: 'Email hoặc mật khẩu không đúng, hoặc email chưa được xác nhận.',
    invalid_email: 'Hãy nhập địa chỉ email hợp lệ.',
    password_too_short: 'Hãy dùng ít nhất 10 ký tự.',
    password_too_long: 'Hãy dùng nhiều nhất 256 ký tự.',
    password_too_common: 'Mật khẩu này quá phổ biến. Hãy chọn mật khẩu khác.',
    wrong_password: 'Mật khẩu hiện tại không đúng.',
    link_invalid: 'Liên kết này đã được dùng hoặc đã hết hạn. Hãy yêu cầu liên kết mới.',
    oauth_state_invalid: 'Lần đăng nhập này đã quá lâu hoặc đã được dùng. Hãy bắt đầu lại.',
    oauth_cancelled: 'Bạn đã hủy đăng nhập.',
    oauth_failed: 'Không đăng nhập được bằng dịch vụ này. Hãy thử lại.',
    oauth_email_unverified: 'Hãy xác minh địa chỉ email của bạn ở dịch vụ này trước.',
    oauth_account_exists:
      'Email này đã có tài khoản. Hãy đăng nhập vào tài khoản đó, rồi thêm cách đăng nhập này trong phần cài đặt.',
    oauth_identity_taken: 'Cách đăng nhập này đã thuộc về một tài khoản khác.',
    oauth_provider_linked:
      'Tài khoản của bạn đã liên kết với dịch vụ này. Hãy gỡ liên kết đó trước.',
    signup_closed: 'Địa chỉ email này chưa được phép tạo tài khoản mới.',
    reauthentication_required: 'Hãy xác nhận đó là bạn: nhập mật khẩu, hoặc đăng nhập lại.',
    last_login_method: 'Đây là cách đăng nhập duy nhất của bạn. Hãy thêm cách khác trước.',
    network_error: 'Không thể kết nối tới máy chủ.',
    unknown: 'Đã xảy ra lỗi không mong muốn.',
  },
}
